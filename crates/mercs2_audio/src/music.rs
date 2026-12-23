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
//! Not ported: the action levels a fight raises (`0x006000A0`; the scripts' own levels are used).
//!
//! The source music of radios and clubs (`0x00600790`) runs in the frame update
//! [`MusicStateMachine::update_sources_and_region`] (`0x00600240`); [`MusicStateMachine::update`] runs the region
//! update without it.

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

/// Queued source entries held by the source-music block: 8 records of 0x10 bytes at block `+0x00`.
pub const SOURCE_QUEUE_LEN: usize = 8;
/// Playlists held by the source-music block: 24 records of 0x30 bytes at block `+0xA4`.
pub const SOURCE_PLAYLISTS: usize = 24;
/// Cue hashes one playlist record holds (record `+0x4..+0x24`).
pub const PLAYLIST_CUES: usize = 8;
/// The float at `0x00B9C650`: the time the in-range byte must stand before `0x00600790` acts on it.
const RANGE_TIME_LIMIT: f32 = 1.5;

/// The float at `0x00DFDB5C` that every source-music event carries (`-1.0` in the image; no instruction writes it).
const EVENT_VALUE: f32 = -1.0;

/// The `0x1C`-byte sound command of the sound system's command queue (`0x0122CEF8`): `0x00600B80` and `0x00600BE0` hand
/// it to the queue's post `0x00446340`, and `0x005FD5F0` drains it into `0x005FD760`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EngineEvent {
    /// `+0x00`: what `0x005FD760` does with it ([`command_request`]): 0 starts the cue on the object, 1 stops it.
    pub kind: u32,
    /// `+0x04`: the key of the object; the source music writes the key of the entry whose playlist plays (block `+0x528`).
    pub key: u32,
    /// `+0x08`: the cue's sound category; the source music writes 2.
    pub category: u32,
    /// `+0x0C`: the hash of the parameter the start gives the cue (`0x00603C89`); the source music writes 0.
    pub param: u32,
    /// `+0x10`: that parameter's value; the source music writes the float at `0x00DFDB5C`.
    pub value: f32,
    /// `+0x14`: the cue (the source music's is block `+0x52C`).
    pub cue: u32,
    /// `+0x18`: set when a report of the cue's start and end is wanted; the source music writes 1.
    pub flag: u8,
}

impl EngineEvent {
    /// The record's bytes; `+0x19..+0x1C`, which the posters leave as their stack had them, are zero.
    pub fn record(&self) -> [u8; 0x1C] {
        let mut b = [0; 0x1C];
        for (at, w) in [(0, self.kind), (4, self.key), (8, self.category), (0xC, self.param), (0x10, self.value.to_bits()), (0x14, self.cue)] {
            b[at..at + 4].copy_from_slice(&w.to_le_bytes());
        }
        b[0x18] = self.flag;
        b
    }

    /// The command a record holds.
    pub fn from_record(b: &[u8; 0x1C]) -> EngineEvent {
        let w = |at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
        EngineEvent { kind: w(0), key: w(4), category: w(8), param: w(0xC), value: f32::from_bits(w(0x10)), cue: w(0x14), flag: b[0x18] }
    }
}

/// A `0x14`-byte cue report: a record of the sound system's report queue (`0x0122DDC0`), which `0x005FADF0` posts to
/// and `0x004F2320` takes from. The sound player lists its own as `{key, cue, status, handle, category}` (`+0x154`);
/// `0x00607B90` posts them in the order here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CueReport {
    /// `+0x0`: the key of the object the cue played on.
    pub key: u32,
    /// `+0x4`: the cue.
    pub cue: u32,
    /// `+0x8`: the category of the command that started it.
    pub category: u32,
    /// `+0xC`: 2 the cue started, 0 it was refused, 1 it ended. The reader `0x00515300` takes 0 as a cancelled line and
    /// 1 as a completed one.
    pub status: u32,
    /// `+0x10`: the cue instance's handle; `0xFFFFFFFF` for a refused start.
    pub handle: u32,
}

impl CueReport {
    /// The record's bytes.
    pub fn record(&self) -> [u8; 0x14] {
        let mut b = [0; 0x14];
        for (at, w) in [(0, self.key), (4, self.cue), (8, self.category), (0xC, self.status), (0x10, self.handle)] {
            b[at..at + 4].copy_from_slice(&w.to_le_bytes());
        }
        b
    }

    /// The report a record holds.
    pub fn from_record(b: &[u8; 0x14]) -> CueReport {
        let w = |at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
        CueReport { key: w(0), cue: w(4), category: w(8), status: w(0xC), handle: w(0x10) }
    }

    /// The report `0x00603C10` lists for a start that asked for one: status 2 with the instance's handle
    /// (`0x00603CD9`), or status 0 with the handle `0xFFFFFFFF` when no instance was made (`0x00603C56`).
    pub fn of_start(key: u32, cue: u32, category: u32, handle: Option<u32>) -> CueReport {
        CueReport { key, cue, category, status: if handle.is_some() { 2 } else { 0 }, handle: handle.unwrap_or(u32::MAX) }
    }

    /// The report `0x006036C0` lists for a cue that asked for one and is gone or finished (`0x006037D7`): status 1.
    pub fn of_end(key: u32, cue: u32, category: u32, handle: u32) -> CueReport {
        CueReport { key, cue, category, status: 1, handle }
    }
}

/// The sound system's two queues. Both are instances of the game's subscriber queue (a reader mask a record, a waiting
/// count a reader, a post to a full queue of 128 dropped, compaction when a mask reaches 0), which
/// `mercs2_engine::subscriber_queue` models; this crate reaches them through this trait. A `reader` is the handle its
/// subscribe answered, the complement of its bit. A pop with the handle 0 (no subscribe made) takes nothing and, as
/// the exe's does, clears the queue's reader mask.
pub trait SoundQueues {
    /// `0x00446340`: post a command to the sound system.
    fn post(&mut self, command: EngineEvent);
    /// `0x0058C7C0` (a buffer of one record): take the next command waiting for `reader`.
    fn take_command(&mut self, reader: u32) -> Result<Option<EngineEvent>, String>;
    /// `0x005FADF0`: post a cue report.
    fn post_report(&mut self, report: CueReport);
    /// `0x004F2320` asked for one record: take the next report waiting for `reader`.
    fn take_report(&mut self, reader: u32) -> Result<Option<CueReport>, String>;
}

/// `0x005FD5F0`'s loop over the command queue (`0x005FD719`..`0x005FD750`): the commands waiting for `reader`, one at a
/// time until a pop takes none, each handed to `perform`.
pub fn take_commands(queues: &mut dyn SoundQueues, reader: u32, mut perform: impl FnMut(EngineEvent)) -> Result<(), String> {
    while let Some(command) = queues.take_command(reader)? {
        perform(command);
    }
    Ok(())
}

/// `0x00607B90` (the sound player's list `+0x154`, count `+0x158`): post every listed report, in order. The list is
/// emptied here; the exe empties it at the start of the player's next update (`0x006073D0`), before anything is added.
pub fn post_reports(listed: &mut Vec<CueReport>, queues: &mut dyn SoundQueues) {
    for report in listed.drain(..) {
        queues.post_report(report);
    }
}

/// The object `0x005FD5B0` reads (`[0x015386C8]`) with the word `[0x0246032C]`: whether a start is held back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandGate {
    /// The object's first 16 bytes: a mute byte at each category, and at `+0xA` the byte `0x005FA950` sets while the
    /// game's time stands (`0x005FA9F5`).
    pub bytes: [u8; 16],
    /// `[0x0246032C]`: the category that starts while `+0xA` is set, besides 2 and 5.
    pub keep: u32,
}

impl CommandGate {
    /// `0x005FD5B0` (body `0x004AA7F0`): a cue of 0 is held back. With the byte `+0xA` set, every category but `keep`,
    /// 2 and 5 is held back; with it clear, a category whose byte is not 0. A category past the bytes held here is an
    /// error (the exe reads on into the object).
    pub fn refuses(&self, category: u32, cue: u32) -> Result<bool, String> {
        if cue == 0 {
            return Ok(true);
        }
        if self.bytes[0xA] != 0 {
            return Ok(!(category == self.keep || category == 2 || category == 5));
        }
        let byte = self.bytes.get(category as usize);
        byte.map(|&b| b != 0).ok_or_else(|| format!("the sound gate 0x005FD5B0 reads category {category}, past its bytes"))
    }
}

/// The cue name hash `0x005FD760` never starts (`0x005FD797`).
pub const NEVER_STARTED_CUE: u32 = 0xBA71_C11C;

/// The request `0x005FD760` hands the sound player (`0x00607510`) for one command.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CueRequest {
    /// The player's operation ([`player_case`]).
    pub op: u32,
    pub key: u32,
    pub cue: u32,
    pub category: u32,
    /// Whether a report is wanted.
    pub flag: u8,
    pub param: u32,
    pub value: f32,
}

/// What the sound player does with a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerCase {
    /// Start the cue on the object (`0x006033C0`).
    Start,
    /// Stop the object's first cue of that hash (`0x00603440`).
    Stop,
    /// `0x00603480` with the object's key.
    Case603480,
    /// Stop the object's cues that loop for ever (`0x00603D20(0, 0, 1)`).
    StopEndless,
    /// Hold the object's cues of that hash, or resume the held ones (`0x00603E30`).
    HoldResume,
}

/// `0x00607610`'s cases by the request's operation (the jump table `0x006076EC`); an operation above 4 does nothing.
pub fn player_case(op: u32) -> Option<PlayerCase> {
    [PlayerCase::Start, PlayerCase::Stop, PlayerCase::Case603480, PlayerCase::StopEndless, PlayerCase::HoldResume]
        .get(op as usize)
        .copied()
}

/// `0x005FD760` up to its call of `0x00607510`. Kind 0 starts, unless the cue is [`NEVER_STARTED_CUE`] or the gate
/// holds it back, and wants a report when the command asks or its category is 6 or 1 (`0x005FD7B7`..`0x005FD7C9`).
/// Kinds 1 to 4 are the operations 1, 4, 2 and 3 (the jump table `0x005FD8A0`). `None` when nothing is asked of the
/// player. The count `0x005FD760` also keeps of category 6 starts (`0x005FFF60`) is the caller's.
pub fn command_request(command: &EngineEvent, gate: &CommandGate) -> Result<Option<CueRequest>, String> {
    let EngineEvent { kind, key, category, param, value, cue, flag } = *command;
    let (op, flag) = match kind {
        0 => {
            if cue == NEVER_STARTED_CUE || gate.refuses(category, cue)? {
                return Ok(None);
            }
            let flag = if flag == 0 && (category == 6 || category == 1) { 1 } else { flag };
            (0, flag)
        }
        1 => (1, flag),
        2 => (4, flag),
        3 => (2, flag),
        4 => (3, flag),
        _ => return Ok(None),
    };
    Ok(Some(CueRequest { op, key, cue, category, flag, param, value }))
}

/// One queued source entry (`0x10` bytes at block `+0x10·i`): `0x005F9400` builds it, `0x006003C0` fills it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourceEntry {
    /// `+0x0`: the entity key whose position is tested; 0 marks a free slot.
    pub handle: u32,
    /// `+0x4`: the hash of the playlist the entry plays.
    pub playlist: u32,
    /// `+0x8`: the radius within which the entry is heard; the constructor writes the float at `0x00BD2154` (25.0).
    pub radius: f32,
    /// `+0xC`: a byte the constructor and `0x006003C0` write 0 to.
    pub flag: u8,
}

impl SourceEntry {
    /// `0x005F9400`: `{0, 0, 25.0 (0x00BD2154), 0}`.
    pub fn initial() -> SourceEntry {
        SourceEntry { handle: 0, playlist: 0, radius: 25.0, flag: 0 }
    }
}

/// One playlist record (`0x30` bytes at block `+0xA4 + 0x30·i`): `0x005F9420` builds it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Playlist {
    /// `+0x0`: the playlist hash; 0 in a free slot.
    pub hash: u32,
    /// `+0x4..+0x24`: the cue hashes.
    pub cues: [u32; PLAYLIST_CUES],
    /// `+0x24`: how many of them are in use.
    pub count: i32,
    /// `+0x28`: seconds the playlist waits before it picks its first cue.
    pub delay: f32,
    /// `+0x2C`: the cue chosen last.
    pub current: u32,
}

impl Playlist {
    /// `0x005F9420`: hash 0, count 0, delay 0.0, current 0 (the cue words are not written).
    pub fn initial() -> Playlist {
        Playlist { hash: 0, cues: [0; PLAYLIST_CUES], count: 0, delay: 0.0, current: 0 }
    }

    /// `0x00600520` (`esi` = the playlist): a cue other than the current one, drawn from the game's random state
    /// (`0x00DFCBAC`, two steps of `x * 0x19660D + 0x3C6EF35F`, [`Lcg::next_draw`]). The record's current cue becomes the
    /// pick when the playlist holds more than one cue, else 0; the pick is returned either way. `None` where the exe's
    /// `DIV` has nothing to divide by (no cue other than the current one): the random state has advanced, nothing is written.
    pub fn pick_other(&mut self, rng: &mut Lcg) -> Option<u32> {
        let others: Vec<u32> = self.cues.iter().copied().take(self.count.max(0) as usize).filter(|&c| c != self.current).collect();
        let draw = rng.next_draw();
        if others.is_empty() {
            println!("[music] 0x00600579: the playlist has no cue other than the current one; the exe divides by zero here");
            return None;
        }
        let pick = others[(draw % others.len() as u32) as usize];
        self.current = if self.count <= 1 { 0 } else { pick };
        Some(pick)
    }
}

/// The source-music block of the music system (`+0xD350`, the object `0x00600790` updates): the music of radios and
/// clubs. The words `+0x88` (the source-music state) and `+0x8C..+0xA0` (the entry states and their count) are held by
/// [`MusicStateMachine`] itself.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceMusicBlock {
    /// `+0x00..+0x80`: the queue of entries.
    pub queue: [SourceEntry; SOURCE_QUEUE_LEN],
    /// `+0x80`: the entry the music plays for (the exe holds its address); `None` is 0.
    pub active_entry: Option<usize>,
    /// `+0x84`: the block's handle as a reader of the report queue. The constructor `0x005F9360` writes 0; `0x005FA280`
    /// stores there the answer of the subscribe `0x004F2460` when it finds 0 (`0x005FA2B8`). The reset `0x006005A0`
    /// does not write it.
    pub report_reader: u32,
    /// `+0x9C`: the state `0x00600790` returns the region to when the entry goes out of range.
    pub resume_state: u32,
    /// `+0xA4..+0x524`: the playlists.
    pub playlists: [Playlist; SOURCE_PLAYLISTS],
    /// `+0x524`: the playlist playing (the exe holds its address); `None` is 0.
    pub active_playlist: Option<usize>,
    /// `+0x528`: the key of the entry whose playlist plays.
    pub listener: u32,
    /// `+0x52C`: the cue chosen last.
    pub cue: u32,
    /// `+0x530`: an event has been sent for the cue.
    pub sent: bool,
    /// `+0x534`: seconds since the playlist was chosen.
    pub playlist_time: f32,
    /// `+0x538`: seconds the in-range byte has stood, up to 1.5 (`0x00B9C650`).
    pub range_time: f32,
    /// `+0x53C`: the region's state hash at the end of the last update.
    pub last_state: u32,
    /// `+0x540`: some queued entry is in range.
    pub in_range: bool,
}

impl SourceMusicBlock {
    /// The block as its constructor `0x005F9360` leaves it: the arrays built by `0x005F9400` (×8) and `0x005F9420`
    /// (×24), `+0x9C` [`DEFAULT_SOURCE_ENTRY_STATE`] (`0x005F9398`), the playing words and `+0x80`, `+0x84` zero. The
    /// words `+0x88`, `+0x8C` and `+0xA0` it also writes are held by [`MusicStateMachine`].
    pub fn initial() -> SourceMusicBlock {
        SourceMusicBlock {
            queue: [SourceEntry::initial(); SOURCE_QUEUE_LEN],
            active_entry: None,
            report_reader: 0,
            resume_state: DEFAULT_SOURCE_ENTRY_STATE,
            playlists: [Playlist::initial(); SOURCE_PLAYLISTS],
            active_playlist: None,
            listener: 0,
            cue: 0,
            sent: false,
            playlist_time: 0.0,
            range_time: 0.0,
            last_state: 0,
            in_range: false,
        }
    }

    /// `0x006003C0` (`edx` = the music system): the first free queue slot (handle 0) takes `{handle, playlist, radius, 0}`.
    /// Returns its index; `None` when all 8 are in use (the exe leaves 8 in `eax`).
    pub fn queue_source(&mut self, handle: u32, playlist: u32, radius: f32) -> Option<usize> {
        let slot = self.queue.iter().position(|e| e.handle == 0)?;
        self.queue[slot] = SourceEntry { handle, playlist, radius, flag: 0 };
        Some(slot)
    }

    /// `0x00600620` (`edx` = the block), the body of `Sound.AddMusicSourcePlaylist`: the first record with hash 0 takes
    /// the hash (`+0x00`) and the delay (`+0x28`). Its cues, count and current cue stay as they were, and a record that
    /// already has the hash does not stop a second one. Returns its index; `None` when all 24 are in use, and nothing
    /// is written.
    pub fn add_playlist(&mut self, hash: u32, delay: f32) -> Option<usize> {
        let slot = self.playlists.iter().position(|p| p.hash == 0)?;
        self.playlists[slot].hash = hash;
        self.playlists[slot].delay = delay;
        Some(slot)
    }

    /// `0x00600660` (`esi` = the hash, `edx` = the block), the body of `Sound.RemoveMusicSourcePlaylist`: the first
    /// record with that hash gets hash 0 and count 0; the playing word `+0x524` is not touched. Returns its index; `None`
    /// when none matches (the exe leaves 24 in `eax`).
    pub fn remove_playlist(&mut self, hash: u32) -> Option<usize> {
        let slot = self.playlists.iter().position(|p| p.hash == hash)?;
        self.playlists[slot].hash = 0;
        self.playlists[slot].count = 0;
        Some(slot)
    }

    /// `0x006006A0` (`esi` = the playlist hash, `edx` = the block, the cue on the stack), the body of
    /// `Sound.AddCueToMusicSourcePlaylist`: the first record with that hash takes `cues[count] = cue`, and its count goes
    /// up by one. Returns its index; `None` when none matches.
    ///
    /// The exe does not bound the count: a ninth cue lands on the count word. A record whose count names no cue word is
    /// refused here with a line, nothing written, and the answer is `None`.
    pub fn add_cue(&mut self, hash: u32, cue: u32) -> Option<usize> {
        let slot = self.playlists.iter().position(|p| p.hash == hash)?;
        let playlist = &mut self.playlists[slot];
        let count = playlist.count;
        let Some(word) = usize::try_from(count).ok().and_then(|at| playlist.cues.get_mut(at)) else {
            println!("[music] 0x006006A0: playlist 0x{hash:08X} counts {count} cues of {PLAYLIST_CUES}; cue 0x{cue:08X} is refused");
            return None;
        };
        *word = cue;
        playlist.count += 1;
        Some(slot)
    }

    /// `0x0066DD80`, the `MusicSource` component's activation of the object `key`. `row` is the object's `MusicSource`
    /// row (`(playlist hash, radius)`), `health` the `+0x4` float of its `RuntimeHealth` row, `scene_flags` the `+0x1A`
    /// byte of its `SceneObject` row, each `None` without the row, and `gate` the byte `0x00DF67F4`
    /// ([`MusicStateMachine::gate`]). With a health above 0.0 (`0x00B9B690`) the source is queued
    /// ([`Self::queue_source`]); otherwise (no health row, or one not above 0.0) only when there is a `SceneObject` row
    /// with bit 0 of the byte clear. Nothing is queued without the component's row or with `gate` clear. Returns the
    /// queue slot taken.
    pub fn activate_source(
        &mut self,
        key: u32,
        row: Option<(u32, f32)>,
        health: Option<f32>,
        scene_flags: Option<u8>,
        gate: bool,
    ) -> Option<usize> {
        let (playlist, radius) = row?;
        let alive = health.is_some_and(|h| h > 0.0) || scene_flags.is_some_and(|f| f & 1 == 0);
        if !(alive && gate) {
            return None;
        }
        self.queue_source(key, playlist, radius)
    }

    /// `0x00600410` (`esi` = the hash, `edx` = the music system): the first playlist whose hash matches gets its count
    /// zeroed. Returns its index; `None` when none matches (the exe leaves 24 in `eax`).
    pub fn clear_playlist(&mut self, hash: u32) -> Option<usize> {
        let slot = self.playlists.iter().position(|p| p.hash == hash)?;
        self.playlists[slot].count = 0;
        Some(slot)
    }

    /// `0x00600B00` (`ecx` = the block, `esi` = the playlist hash, `[esp+4]` = the key): with no playlist playing, the first
    /// playlist of that hash (or none) becomes the playing one, the key and the zero cue, flag and time are stored, and the
    /// time starts at the playlist's delay word (0.0 with none). Returns whether a playlist was found; with one already
    /// playing nothing is written and it returns false.
    pub fn select_playlist(&mut self, hash: u32, key: u32) -> bool {
        if self.active_playlist.is_some() {
            return false;
        }
        let found = self.playlists.iter().position(|p| p.hash == hash);
        self.active_playlist = found;
        self.listener = key;
        self.cue = 0;
        self.sent = false;
        self.playlist_time = found.map_or(0.0, |i| self.playlists[i].delay);
        found.is_some()
    }

    /// `0x00600B80` (`edi` = the block): the playing playlist picks a cue other than its current one ([`Playlist::pick_other`]),
    /// which goes to `+0x52C`, and the command `{0, key, 2, 0, -1.0, cue, 1}` is posted (`0x00446340`). Nothing is written
    /// or posted when no playlist plays or the pick faults.
    pub fn pick_and_send(&mut self, rng: &mut Lcg, queues: &mut dyn SoundQueues) {
        let Some(slot) = self.active_playlist else { return };
        let Some(cue) = self.playlists[slot].pick_other(rng) else { return };
        self.cue = cue;
        queues.post(EngineEvent { kind: 0, key: self.listener, category: 2, param: 0, value: EVENT_VALUE, cue, flag: 1 });
    }

    /// `0x00600BE0` (`esi` = the block): the command `{1, key, 2, 0, -1.0, cue, 1}` is posted (`0x00446340`) and `+0x530`
    /// is set.
    pub fn send_stop(&mut self, queues: &mut dyn SoundQueues) {
        queues.post(EngineEvent { kind: 1, key: self.listener, category: 2, param: 0, value: EVENT_VALUE, cue: self.cue, flag: 1 });
        self.sent = true;
    }

    /// `0x00600A80` (`esi` = the block): takes the reports waiting for the reader `+0x84` one at a time until none is
    /// left (`0x004F2320`); one naming the key `+0x528` and the cue `+0x52C` (as it then stands) with a status of 1 or 0
    /// clears `+0x52C`, `+0x530` and `+0x534` (`0x00600AA0`..`0x00600AD4`).
    pub fn drain_events(&mut self, queues: &mut dyn SoundQueues) -> Result<(), String> {
        while let Some(report) = queues.take_report(self.report_reader)? {
            if report.key == self.listener && report.cue == self.cue && (report.status == 1 || report.status == 0) {
                self.cue = 0;
                self.sent = false;
                self.playlist_time = 0.0;
            }
        }
        Ok(())
    }

    /// `0x006005A0` (`eax` = the block): the playing entry, playlist, key, cue, flag, times and in-range byte are cleared,
    /// `+0x9C` takes [`DEFAULT_SOURCE_ENTRY_STATE`], and every playlist's hash and count are zeroed (the cue words and the
    /// rest of the record are not written). The two words `+0x88` and `+0x8C` it also writes are held by
    /// [`MusicStateMachine`].
    pub fn reset(&mut self) {
        self.resume_state = DEFAULT_SOURCE_ENTRY_STATE;
        self.active_entry = None;
        self.active_playlist = None;
        self.listener = 0;
        self.cue = 0;
        self.sent = false;
        self.playlist_time = 0.0;
        self.last_state = 0;
        self.in_range = false;
        for p in &mut self.playlists {
            p.hash = 0;
            p.count = 0;
        }
    }
}

/// What a frame's source music reads and writes outside the music system: the three arguments of
/// [`MusicStateMachine::update_source_music`] of the same names.
pub struct SourceFrame<'a> {
    pub listener: Option<[f32; 3]>,
    pub transform: &'a mut dyn FnMut(u32) -> Option<[f32; 3]>,
    pub queues: &'a mut dyn SoundQueues,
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
    /// The rest of the source-music block at `+0xD350`: the queue, the playlists and the playing words.
    source: SourceMusicBlock,
    /// The regions whose lack of a state [`MusicStateMachine::update_source_music`] has already logged.
    told_no_state: std::collections::BTreeSet<usize>,
    /// The regions for which the unported action-level update `0x006000A0` has already been logged.
    told_action_levels: std::collections::BTreeSet<usize>,
    /// The byte `0x00DF67F4`: every `Sound.*` music function returns at once while it is zero. Its start value in the
    /// image is 1; its only writer is the startup-config parser `0x004C2C20` (`0x004C3416`, config key `0x5784CD45`).
    gate: bool,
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
            source: SourceMusicBlock::initial(),
            told_no_state: std::collections::BTreeSet::new(),
            told_action_levels: std::collections::BTreeSet::new(),
            gate: true,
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

    /// The gate byte `0x00DF67F4` (1 at start).
    pub fn gate(&self) -> bool {
        self.gate
    }

    /// Sets the gate byte `0x00DF67F4`. Its only writer in the exe is the startup-config parser `0x004C2C20` (`0x004C3416`:
    /// config key `0x5784CD45`, the value is stored as `!= 0`). Nothing in this workspace calls this: the port does not
    /// read that key.
    pub fn set_gate(&mut self, on: bool) {
        self.gate = on;
    }

    /// `Sound.SetDynamicMusic(bEnable)` (`0x005E16E0` → `FUN_005FB3B0`): returns at once while the gate byte
    /// (`0x00DF67F4`) is zero, else writes `+0x1160` of each of the `+0xD8C4` regions the music system holds (one per
    /// `AddFactionMusic`; the loop of `0x005FB3C7`..`0x005FB3E1` runs that many times).
    pub fn set_dynamic(&mut self, enable: bool) {
        if !self.gate {
            return;
        }
        let held = self.region_names.len();
        for region in self.regions.iter_mut().take(held) {
            region.dynamic = enable;
        }
    }

    /// `Sound.SetTimerUpdateMusic(bEnable)` (`0x005E17A0` → `0x005FB3F0`): returns at once while the gate byte
    /// (`0x00DF67F4`) is zero, else writes the byte `+0x1161` of
    /// each of the `+0xD8C4` regions the music system holds (one per `AddFactionMusic`). The caller
    /// hands the function the Lua boolean, so the byte is 0 or 1.
    pub fn set_timer_update(&mut self, enable: bool) {
        if !self.gate {
            return;
        }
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
    /// source-music block (`+0xD350`), which [`MusicStateMachine::reset_source_music`] resets.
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
        self.reset_source_music();
    }

    /// `0x006005A0`: the source-music block's reset ([`SourceMusicBlock::reset`]) with the words the machine holds:
    /// `+0x88` the source-music state ([`DEFAULT_SOURCE_MUSIC_STATE`]) and `+0x8C` / `+0xA0` the entry list, one entry,
    /// [`DEFAULT_SOURCE_ENTRY_STATE`].
    pub fn reset_source_music(&mut self) {
        self.source.reset();
        self.source_music = DEFAULT_SOURCE_MUSIC_STATE;
        self.source_entry_states = vec![DEFAULT_SOURCE_ENTRY_STATE];
    }

    /// The source-music block (`+0xD350`).
    pub fn source_block(&self) -> &SourceMusicBlock {
        &self.source
    }

    /// The source-music block, writable.
    pub fn source_block_mut(&mut self) -> &mut SourceMusicBlock {
        &mut self.source
    }

    /// Whether `0x00600240` calls the action-level update `0x006000A0` for a player whose record it holds: with the
    /// action levels unlocked (`+0xD911` zero, `0x00600310`) and the current region dynamic (`+0x1160`, `0x00600329`).
    fn action_levels_due(&self) -> bool {
        !self.action_level_locked && self.region().dynamic
    }

    /// `0x00600240`, the music system's update of a frame: the action levels, then the music of the queued sources
    /// ([`MusicStateMachine::update_source_music`], `0x00600790`), then the current region's state update
    /// (`0x00600F80`), which therefore takes in the same frame a state the sources asked for. Both draw from the one
    /// random state `rng`, the sources first. `listener`, `transform` and `queues` are those of
    /// [`MusicStateMachine::update_source_music`].
    ///
    /// Left out: the player's record in the table of 8 at `[0x01175E54]+0x3CE4` (looked up, or made by `0x00582C40`) and
    /// the action-level update `0x006000A0` on it, and the message `0x006FC230` the exe sends when `+0xD90C` changes
    /// with the byte `0x00DFBD78` set.
    pub fn update_sources_and_region(
        &mut self,
        dt: f32,
        listener: Option<[f32; 3]>,
        transform: &mut dyn FnMut(u32) -> Option<[f32; 3]>,
        queues: &mut dyn SoundQueues,
        rng: &mut Lcg,
    ) -> Result<(), String> {
        if self.action_levels_due() && self.told_action_levels.insert(self.current_region) {
            println!("[unported] 0x006000A0 the action levels are not raised by the fight");
        }
        self.update_source_music(dt, self.current_region, listener, transform, queues, rng)?;
        self.update_region(dt, rng);
        Ok(())
    }

    /// `0x006006E0` (`ecx` = the block, `edi` = the current region, the key on the stack): the source of the object `key`
    /// is taken out of the queue. When the playing entry is that object's, the region is asked back to the state `+0x9C`
    /// and nothing plays; the block's entry, if it has one, then takes [`SourceEntry::initial`]'s words.
    pub fn remove_source(&mut self, region: usize, key: u32) {
        for i in 0..SOURCE_QUEUE_LEN {
            if self.source.active_entry.is_some_and(|a| self.source.queue[a].handle == key) {
                let resume = self.source.resume_state;
                let r = &mut self.regions[region];
                r.requested = resume;
                r.request_pending = false;
                self.source.active_playlist = None;
                self.source.active_entry = None;
            }
            if self.source.queue[i].handle == key {
                self.source.queue[i] = SourceEntry::initial();
                return;
            }
        }
    }

    /// `0x0066DE20`, the `MusicSource` component's deactivation of the object `key`: with the component's row and the
    /// byte `0x00DF67F4` set ([`Self::gate`]), the source is taken out of the queue (`0x006006E0`,
    /// [`Self::remove_source`] on the current region).
    pub fn deactivate_source(&mut self, key: u32, has_row: bool) {
        if has_row && self.gate {
            self.remove_source(self.current_region, key);
        }
    }

    /// The `MusicSource` part of `0x005FE210`, which `0x005FDA10` runs for each object that goes
    /// (`0x005FE2F9`..`0x005FE322`): with the component's row the source is taken out of the queue. The byte
    /// `0x00DF67F4` is not tested here. The function's `SoundEffect` messages and its `0x017BDEE8` record are not part
    /// of this.
    pub fn remove_object_source(&mut self, key: u32, has_row: bool) {
        if has_row {
            self.remove_source(self.current_region, key);
        }
    }

    /// `0x00600790(block, dt, region)`, run by `0x00600240` once a frame before the region update: the music of the
    /// queued sources. `listener` is the position at `[0x01175FAC]+0x9C` when the word at `+0x11C` is positive (else
    /// `None`); `transform` is GetTransform (`0x00665AF0`): an entry key's position, `None` when it has none. An entry is
    /// in range when its radius exceeds the distance to the listener (the root taken by `0x00401740`, at 53 bits). When
    /// the in-range byte has stood for 1.5 s (`0x00B9C650`) an entry that came into range requests the source-music state
    /// and a playlist, and the playing entry's leaving restores the state `+0x9C` holds; then the playing playlist waits
    /// its delay, picks a cue and posts it, and `0x00600A80` takes the reports. `region` is the current region, whose state
    /// the exe reads at its end whatever happened: a region without a state is read at address 0 there, which the port
    /// does not do. For such a region only the reports are taken, and a line is logged the first time.
    pub fn update_source_music(
        &mut self,
        dt: f32,
        region: usize,
        listener: Option<[f32; 3]>,
        transform: &mut dyn FnMut(u32) -> Option<[f32; 3]>,
        queues: &mut dyn SoundQueues,
        rng: &mut Lcg,
    ) -> Result<(), String> {
        let Some(state_hash) = self.region_state_hash(region) else {
            if self.told_no_state.insert(region) {
                println!("[music] 0x00600790: region {region} has no state; the exe reads address 0 at 0x006008FB and 0x00600A5C");
            }
            // The exe's update ends in the report drain on every path that ends; an undrained reader fills the queue.
            return self.source.drain_events(queues);
        };
        let old_in_range = self.source.in_range;
        self.source.in_range = false;
        let Some(at) = listener else {
            self.source.drain_events(queues)?;
            self.source.last_state = state_hash;
            return Ok(());
        };
        let (mut entering, mut leaving) = (None, None);
        for i in 0..SOURCE_QUEUE_LEN {
            let entry = self.source.queue[i];
            if entry.handle == 0 {
                continue;
            }
            let Some(p) = transform(entry.handle) else { continue };
            let (dz, dy, dx) = (at[2] - p[2], at[1] - p[1], at[0] - p[0]);
            let distance = f64::from((dz * dz + dy * dy) + dx * dx).sqrt();
            let inside = f64::from(entry.radius) > distance;
            let playing = self.source.active_entry.is_some_and(|a| self.source.queue[a].handle == entry.handle);
            if inside {
                if self.source.active_entry.is_none() {
                    entering = Some(i);
                }
                self.source.in_range = true;
            } else if playing {
                leaving = Some(i);
            }
        }
        let t = self.source.range_time + dt;
        // `COMISS` + `JC`: a NaN counts as "below", so only an ordered `>=` clamps or acts.
        self.source.range_time = if t >= RANGE_TIME_LIMIT { RANGE_TIME_LIMIT } else { t };
        if old_in_range != self.source.in_range {
            self.source.range_time = 0.0;
        }
        if self.source.range_time >= RANGE_TIME_LIMIT {
            if let Some(i) = entering {
                let is_source_state = state_hash == self.source_music;
                let known = self.source_entry_states.contains(&state_hash);
                if known && !is_source_state {
                    self.source.resume_state = state_hash;
                }
                if known || is_source_state {
                    let entry = self.source.queue[i];
                    if self.source.select_playlist(entry.playlist, entry.handle) {
                        self.source.active_entry = Some(i);
                        let source_music = self.source_music;
                        let r = &mut self.regions[region];
                        r.requested = source_music;
                        r.request_pending = false;
                    }
                }
            }
            if leaving.is_some() && state_hash == self.source_music {
                let resume = self.source.resume_state;
                let r = &mut self.regions[region];
                r.requested = resume;
                r.request_pending = false;
                self.source.active_playlist = None;
                self.source.active_entry = None;
            }
        }
        if let Some(slot) = self.source.active_playlist {
            if self.source.cue == 0 {
                self.source.playlist_time += dt;
                let delay = self.source.playlists[slot].delay;
                if self.source.playlist_time >= delay {
                    self.source.playlist_time = delay;
                    self.source.pick_and_send(rng, queues);
                }
            }
        } else if self.source.cue != 0 && !self.source.sent {
            self.source.send_stop(queues);
        }
        let held = self.regions[region].held.and_then(|h| h.state).is_some();
        let left_source_state = self.source.last_state == self.source_music && state_hash != self.source_music && !held;
        if self.source.active_entry.is_some() && left_source_state {
            self.source.active_playlist = None;
            self.source.active_entry = None;
        }
        self.source.drain_events(queues)?;
        self.source.last_state = state_hash;
        Ok(())
    }

    /// The name hash of the state the region is in (`[[region+0x1164]]`).
    fn region_state_hash(&self, region: usize) -> Option<u32> {
        let at = self.regions[region].progress.state?;
        Some(self.regions[at.region].states[at.state].name_hash)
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

    /// [`Self::update`] with the music of the queued sources: [`Self::update_sources_and_region`] in place of the region
    /// update alone.
    pub fn update_with_sources(
        &mut self,
        dt: f32,
        rng: &mut Lcg,
        pal: &mut PalRng,
        cues: &mut dyn MusicCues,
        sources: SourceFrame<'_>,
    ) -> Result<(), String> {
        let SourceFrame { listener, transform, queues } = sources;
        self.update_sources_and_region(dt, listener, transform, queues, rng)?;
        self.carry_out_orders(pal, cues);
        self.update_manager(dt, pal, cues);
        Ok(())
    }

    fn record(&self, at: StateRef) -> &MusicState {
        &self.regions[at.region].states[at.state]
    }

    /// `0x00600F80` for the current region, which holds no state before its first `AddMusicState`.
    ///
    /// A requested state is taken whether or not dynamic music is on; the flag (`+0x1160`) gates only
    /// the moves the region makes by itself. The action levels are the ones the scripts set: the update
    /// that raises them in a fight (`0x006000A0`) is not ported.
    ///
    /// With a queued source in range (the source block's `+0x540`), a move about to be made into a state of the
    /// entry list (`0x00600760`) stores that state's hash in `+0x9C` and is made into the source-music state `+0x88`
    /// instead (`0x006011B0`..`0x006011DD`).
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
            let entered = self.regions[here].states[to].name_hash;
            let target = if self.source.in_range && self.source_entry_states.contains(&entered) {
                self.source.resume_state = entered;
                let source = self.regions[here].state_index(self.source_music);
                if source.is_none() {
                    println!("[music] 0x006011D8: the region has no source-music state; the exe enters the null record 0x00601470 answers");
                }
                source
            } else {
                Some(to)
            };
            if let Some(to) = target.filter(|_| p.p6 <= self.regions[here].progress.stay) {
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
    /// pending byte (`+0x1163`). The function does nothing while the gate byte `0x00DF67F4` is zero.
    pub fn request_hash(&mut self, hash: u32) {
        if !self.gate {
            return;
        }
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

    /// `0x005FB3B0` (`SetDynamicMusic`) writes `+0x1160` of the regions held (`+0xD8C4`), which start at 1: a call before
    /// any `AddFactionMusic` writes none, and the gate byte zero writes none.
    #[test]
    fn set_dynamic_writes_the_regions_held() {
        let mut m = MusicStateMachine::new();
        m.set_dynamic(false);
        assert!(m.regions().iter().all(|r| r.dynamic()), "no region held: nothing written");
        m.add_faction_music("pmc").unwrap();
        m.add_faction_music("china").unwrap();
        assert!(m.is_dynamic());
        m.set_dynamic(false);
        assert!(m.regions().iter().take(2).all(|r| !r.dynamic()));
        assert!(m.regions().iter().skip(2).all(|r| r.dynamic()));
        assert!(!m.is_dynamic());
        m.set_gate(false);
        m.set_dynamic(true);
        assert!(!m.is_dynamic(), "gate byte 0: returns at once");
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
    use super::fn_vectors_m_music_drive::TestQueues;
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
    /// other bytes of every region as they were. Rows run with the gate byte `0x00DF67F4` at 0 and at 1 (the last input).
    #[test]
    fn fn_005fb430_request_hash() {
        let v = load(include_str!("../tests/fn_vectors/005fb430.vec"), "0x005fb430");
        assert_eq!(v.cases.len(), 109);
        let mut seen = [0usize; 3];
        let mut gates = [0usize; 2];
        for c in &v.cases {
            let mut m = MusicStateMachine::new();
            for name in ["a", "b", "c"] {
                m.add_faction_music(name).unwrap();
            }
            m.set_gate(c.inputs[6][0] != 0);
            gates[usize::from(m.gate())] += 1;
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
        assert!(gates.iter().all(|&n| n > 0), "the gate byte was 0 and 1: {gates:?}");
    }

    /// `0x005FB3F0` against `MusicStateMachine::set_timer_update`: byte `+0x1161` of the first `count` regions; every other
    /// byte as it was. Rows run with the gate byte `0x00DF67F4` at 0 and at 1 (the last input).
    #[test]
    fn fn_005fb3f0_set_timer_update() {
        let v = load(include_str!("../tests/fn_vectors/005fb3f0.vec"), "0x005fb3f0");
        assert_eq!(v.cases.len(), 77);
        let (mut counts, mut flags, mut gates) = ([0usize; 5], [0usize; 2], [0usize; 2]);
        for c in &v.cases {
            let count = word(&c.inputs[2], 0) as i32;
            assert!(count <= 4096, "case {}: {count} states would size the machine", c.index);
            let flag = c.inputs[1][0] != 0;
            let mut m = MusicStateMachine::new();
            for i in 0..count.max(0) {
                m.add_faction_music(&format!("r{i}")).unwrap();
            }
            m.set_gate(c.inputs[6][0] != 0);
            gates[usize::from(m.gate())] += 1;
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
        assert!(gates.iter().all(|&n| n > 0), "the gate byte was 0 and 1: {gates:?}");
    }

    /// `0x005FB3B0` against `MusicStateMachine::set_dynamic`: byte `+0x1160` of the first `count` regions the exe holds
    /// (fewer than 12; counts 0 to 3 here) and no other byte; the gate byte `0x00DF67F4` at 0 and at 1 (the last input).
    #[test]
    fn fn_005fb3b0_set_dynamic() {
        let v = load(include_str!("../tests/fn_vectors/005fb3b0.vec"), "0x005fb3b0");
        assert_eq!(v.cases.len(), 77);
        let (mut counts, mut flags, mut gates) = ([0usize; 5], [0usize; 2], [0usize; 2]);
        for c in &v.cases {
            let count = word(&c.inputs[2], 0) as i32;
            assert!(count <= 4096, "case {}: {count} states would size the machine", c.index);
            let flag = c.inputs[1][0] != 0;
            let mut m = MusicStateMachine::new();
            for i in 0..count.max(0) {
                m.add_faction_music(&format!("r{i}")).unwrap();
            }
            m.set_gate(c.inputs[6][0] != 0);
            gates[usize::from(m.gate())] += 1;
            load_windows(&mut m, c, 3, 4);
            m.set_dynamic(flag);
            for j in 0..3 {
                let r = &m.regions[j];
                let want = [u8::from(r.dynamic), u8::from(r.timer_update), c.inputs[3 + j][2], u8::from(r.request_pending)];
                assert_eq!(c.outputs[j], want, "case {} region {j} count {count} flag {flag}", c.index);
            }
            counts[(count + 1) as usize] += 1;
            flags[usize::from(flag)] += 1;
        }
        assert!(counts.iter().all(|&n| n > 0) && flags.iter().all(|&n| n > 0), "every count and flag: {counts:?} {flags:?}");
        assert!(gates.iter().all(|&n| n > 0), "the gate byte was 0 and 1: {gates:?}");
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

    /// The music system as the image places it: the block `M + 0xD350`, its playlists at `+0xA4`.
    const BLOCK: u32 = 0x0118_D350;
    const PLAYLISTS: u32 = 0x0118_D3F4;

    fn queue_from(bytes: &[u8]) -> [SourceEntry; SOURCE_QUEUE_LEN] {
        std::array::from_fn(|i| SourceEntry {
            handle: word(bytes, i * 0x10),
            playlist: word(bytes, i * 0x10 + 4),
            radius: f32::from_bits(word(bytes, i * 0x10 + 8)),
            flag: bytes[i * 0x10 + 0xC],
        })
    }

    fn playlist_from(bytes: &[u8]) -> Playlist {
        Playlist {
            hash: word(bytes, 0),
            cues: std::array::from_fn(|k| word(bytes, 4 + 4 * k)),
            count: word(bytes, 0x24) as i32,
            delay: f32::from_bits(word(bytes, 0x28)),
            current: word(bytes, 0x2C),
        }
    }

    fn playlists_from(bytes: &[u8]) -> [Playlist; SOURCE_PLAYLISTS] {
        std::array::from_fn(|i| playlist_from(&bytes[i * 0x30..i * 0x30 + 0x30]))
    }

    /// `0x005F9400` against `SourceEntry::initial`: words 0 and 4, the float, the byte; bytes `+0xD..+0xF` as they were.
    #[test]
    fn fn_005f9400_source_entry_initial() {
        let v = load(include_str!("../tests/fn_vectors/005f9400.vec"), "0x005f9400");
        assert_eq!(v.cases.len(), 13);
        let e = SourceEntry::initial();
        for c in &v.cases {
            let (i, o) = (&c.inputs[0], &c.outputs[0]);
            assert_eq!([word(o, 0), word(o, 4), word(o, 8), u32::from(o[0xC])], [e.handle, e.playlist, e.radius.to_bits(), u32::from(e.flag)], "case {}", c.index);
            assert_eq!(o[0xD..], i[0xD..], "case {}: bytes +0xD..+0xF are not written", c.index);
        }
    }

    /// `0x005F9420` against `Playlist::initial`: hash, count, delay, current; the cue words as they were.
    #[test]
    fn fn_005f9420_playlist_initial() {
        let v = load(include_str!("../tests/fn_vectors/005f9420.vec"), "0x005f9420");
        assert_eq!(v.cases.len(), 13);
        let p = Playlist::initial();
        for c in &v.cases {
            let (i, o) = (&c.inputs[0], &c.outputs[0]);
            assert_eq!([word(o, 0), word(o, 0x24), word(o, 0x28), word(o, 0x2C)], [p.hash, p.count as u32, p.delay.to_bits(), p.current], "case {}", c.index);
            assert_eq!(o[4..0x24], i[4..0x24], "case {}: the cue words are not written", c.index);
        }
    }

    /// `0x006003C0` against `SourceMusicBlock::queue_source`: the record written (handle, playlist, radius, byte) and the
    /// address returned (`block + 0x10 * slot`, or 8 when the queue is full).
    #[test]
    fn fn_006003c0_queue_source() {
        let v = load(include_str!("../tests/fn_vectors/006003c0.vec"), "0x006003c0");
        assert_eq!(v.cases.len(), 146);
        let (mut slots, mut full) = ([0usize; SOURCE_QUEUE_LEN], 0);
        for c in &v.cases {
            let mut b = SourceMusicBlock::initial();
            b.queue = queue_from(&c.inputs[4]);
            let got = b.queue_source(c.input_u32(1), c.input_u32(2), c.input_f32(3));
            let want = got.map_or(8, |i| BLOCK + 0x10 * i as u32);
            assert_eq!(c.output_u32(0), want, "case {}", c.index);
            let o = &c.outputs[1];
            for (i, e) in b.queue.iter().enumerate() {
                assert_eq!([word(o, i * 0x10), word(o, i * 0x10 + 4), word(o, i * 0x10 + 8), u32::from(o[i * 0x10 + 0xC])], [e.handle, e.playlist, e.radius.to_bits(), u32::from(e.flag)], "case {} slot {i}", c.index);
            }
            match got {
                Some(i) => slots[i] += 1,
                None => full += 1,
            }
        }
        assert!(slots.iter().all(|&n| n > 0) && full > 0, "every slot and the full queue: {slots:?} {full}");
    }

    /// `0x00600410` against `SourceMusicBlock::clear_playlist`: the first record of that hash has its count zeroed; the
    /// address returned is `0x0118D3F4 + 0x30 * slot` or 24.
    #[test]
    fn fn_00600410_clear_playlist() {
        let v = load(include_str!("../tests/fn_vectors/00600410.vec"), "0x00600410");
        assert_eq!(v.cases.len(), 103);
        let (mut hit, mut miss) = (0, 0);
        for c in &v.cases {
            let mut b = SourceMusicBlock::initial();
            b.playlists = playlists_from(&c.inputs[2]);
            let got = b.clear_playlist(c.input_u32(0));
            assert_eq!(c.output_u32(0), got.map_or(24, |i| PLAYLISTS + 0x30 * i as u32), "case {}", c.index);
            for (i, p) in b.playlists.iter().enumerate() {
                assert_eq!([word(&c.outputs[1], i * 0x30), word(&c.outputs[1], i * 0x30 + 0x24)], [p.hash, p.count as u32], "case {} slot {i}", c.index);
            }
            if got.is_some() { hit += 1 } else { miss += 1 }
        }
        assert!(hit > 0 && miss > 0, "a match and none: {hit} {miss}");
    }

    /// `0x00600B00` against `SourceMusicBlock::select_playlist`: `al`, and the window `+0x524..+0x544`. A playing word of 1
    /// (the spec's non-zero value) is held as some playlist playing; the port holds an index, so that row is compared as
    /// "the window is not written".
    #[test]
    fn fn_00600b00_select_playlist() {
        let v = load(include_str!("../tests/fn_vectors/00600b00.vec"), "0x00600b00");
        assert_eq!(v.cases.len(), 105);
        let (mut busy, mut found, mut none) = (0, 0, 0);
        for c in &v.cases {
            let (win, o) = (&c.inputs[3], &c.outputs[1]);
            let mut b = SourceMusicBlock::initial();
            b.playlists = playlists_from(&c.inputs[4]);
            b.active_playlist = (word(win, 0) != 0).then_some(0);
            let ok = b.select_playlist(c.input_u32(1), c.input_u32(2));
            assert_eq!(c.output_u32(0) & 0xFF, u32::from(ok), "case {}", c.index);
            if word(win, 0) != 0 {
                assert_eq!(o, win, "case {}: a playlist is playing, nothing is written", c.index);
                busy += 1;
                continue;
            }
            let playing = b.active_playlist.map_or(0, |i| PLAYLISTS + 0x30 * i as u32);
            assert_eq!([word(o, 0), word(o, 4), word(o, 8), u32::from(o[0xC]), word(o, 0x10)], [playing, b.listener, b.cue, u32::from(b.sent), b.playlist_time.to_bits()], "case {}", c.index);
            if ok { found += 1 } else { none += 1 }
        }
        assert!(busy > 0 && found > 0 && none > 0, "playing, found, none: {busy} {found} {none}");
    }

    /// `0x00600520` against `Playlist::pick_other`: `eax`, the record's current cue and the random state.
    #[test]
    fn fn_00600520_pick_other_cue() {
        let v = load(include_str!("../tests/fn_vectors/00600520.vec"), "0x00600520");
        assert_eq!(v.cases.len(), 65);
        let (mut single, mut many) = (0, 0);
        for c in &v.cases {
            let mut p = playlist_from(&c.inputs[0]);
            let mut rng = Lcg::new(c.input_u32(1));
            let got = p.pick_other(&mut rng).expect("every row has a cue other than the current one");
            assert_eq!(c.output_u32(0), got, "case {} pick", c.index);
            assert_eq!(word(&c.outputs[1], 0x2C), p.current, "case {} current cue", c.index);
            assert_eq!(word(&c.outputs[2], 0), rng.state, "case {} random state", c.index);
            assert_eq!(c.outputs[1][..0x2C], c.inputs[0][..0x2C], "case {}: nothing else is written", c.index);
            if p.count <= 1 { single += 1 } else { many += 1 }
        }
        assert!(single > 0 && many > 0, "count 1 and more: {single} {many}");
    }

    /// The engine event record `0x00446340` copies: 0x1C bytes at `0x0122CF20` and the count word `0x0122CEF8`.
    fn event_matches(e: &EngineEvent, record: &[u8], count: &[u8]) -> bool {
        word(count, 0) == 1
            && [word(record, 0), word(record, 4), word(record, 8), word(record, 0xC), word(record, 0x10), word(record, 0x14), u32::from(record[0x18])]
                == [e.kind, e.key, e.category, e.param, e.value.to_bits(), e.cue, u32::from(e.flag)]
    }

    /// The commands a row of `0x00600790` left in the queue (count word output 3, first record output 4) against the
    /// port's posts: at most one a frame.
    fn assert_posts(c: &Case, posted: &[EngineEvent]) {
        let count = word(&c.outputs[3], 0) as usize;
        assert!(count <= 1, "case {}: {count} commands", c.index);
        assert_eq!(posted.len(), count, "case {}: {posted:?}", c.index);
        if let [e] = posted {
            assert!(event_matches(e, &c.outputs[4], &c.outputs[3]), "case {} command {e:?}", c.index);
        }
    }

    /// `0x00600BE0` against `SourceMusicBlock::send_stop`: the event it pushes and `+0x530`.
    #[test]
    fn fn_00600be0_send_stop() {
        let v = load(include_str!("../tests/fn_vectors/00600be0.vec"), "0x00600be0");
        assert_eq!(v.cases.len(), 21);
        for c in &v.cases {
            let win = &c.inputs[1];
            let mut b = SourceMusicBlock::initial();
            b.listener = word(win, 4);
            b.cue = word(win, 8);
            let mut q = TestQueues::default();
            b.send_stop(&mut q);
            assert_eq!(q.posted.len(), 1, "case {}", c.index);
            assert!(event_matches(&q.posted[0], &c.outputs[2], &c.outputs[1]), "case {} event {:?}", c.index, q.posted);
            assert_eq!(c.outputs[0][0xC], u8::from(b.sent), "case {} sent byte", c.index);
            assert_eq!(c.outputs[0][..0xC], win[..0xC], "case {}", c.index);
        }
    }

    /// `0x00600B80` against `SourceMusicBlock::pick_and_send`: the playlist's current cue, `+0x52C`, the random state and
    /// the event it pushes.
    #[test]
    fn fn_00600b80_pick_and_send() {
        let v = load(include_str!("../tests/fn_vectors/00600b80.vec"), "0x00600b80");
        assert_eq!(v.cases.len(), 36);
        let mut slots = std::collections::BTreeSet::new();
        for c in &v.cases {
            let win = &c.inputs[1];
            let mut b = SourceMusicBlock::initial();
            b.playlists = playlists_from(&c.inputs[2]);
            let slot = ((word(win, 0) - PLAYLISTS) / 0x30) as usize;
            b.active_playlist = Some(slot);
            b.listener = word(win, 4);
            let mut rng = Lcg::new(c.input_u32(3));
            let mut q = TestQueues::default();
            b.pick_and_send(&mut rng, &mut q);
            assert_eq!(q.posted.len(), 1, "case {}: every row has a cue other than the current one", c.index);
            assert_eq!(word(&c.outputs[0], 8), b.cue, "case {} cue", c.index);
            for (i, p) in b.playlists.iter().enumerate() {
                assert_eq!(word(&c.outputs[1], i * 0x30 + 0x2C), p.current, "case {} slot {i} current cue", c.index);
            }
            assert_eq!(word(&c.outputs[2], 0), rng.state, "case {} random state", c.index);
            assert!(event_matches(&q.posted[0], &c.outputs[4], &c.outputs[3]), "case {} event {:?}", c.index, q.posted);
            slots.insert(slot);
        }
        assert_eq!(slots.into_iter().collect::<Vec<_>>(), [0, 7, 23], "the playing playlist");
    }

    /// `0x00600A80` against `SourceMusicBlock::drain_events` with the report queue empty: the exe writes nothing and the
    /// port leaves the block as it is. `fn_00600a80_queue_holding_reports` runs the queue holding reports.
    #[test]
    fn fn_00600a80_drain_events_queue_empty() {
        let v = load(include_str!("../tests/fn_vectors/00600a80.vec"), "0x00600a80");
        assert_eq!(v.cases.len(), 13);
        for c in &v.cases {
            let before = SourceMusicBlock::initial();
            let mut b = before.clone();
            b.drain_events(&mut TestQueues::default()).unwrap();
            assert_eq!(b, before, "case {}", c.index);
            assert_eq!(c.outputs[0], c.inputs[2], "case {}: the exe writes nothing", c.index);
        }
    }

    /// `0x00600790` against `MusicStateMachine::update_source_music`, with GetTransform (`0x00665AF0`) answering false for
    /// every handle (the image's entity tables are empty): the in-range timer, the playlist timer and pick, the stop send, the
    /// clearing on leaving the source-music state, and the last-state word. The branches that need an entry's position
    /// (entering, leaving, the playlist choice they start) are not run by these rows. The command each row posts, or that
    /// it posts none, is compared. The pointer words `+0x80` and `+0x524` are compared as set or clear (the port holds
    /// indices).
    #[test]
    fn fn_00600790_update_source_music_no_position() {
        let v = load(include_str!("../tests/fn_vectors/00600790.vec"), "0x00600790");
        assert_eq!(v.cases.len(), 100);
        let (mut listening, mut quiet, mut picked, mut stopped, mut cleared) = (0, 0, 0, 0, 0);
        for c in &v.cases {
            let (i, o) = (&c.inputs[3], &c.outputs[0]);
            let (reg, state_hash) = (&c.inputs[4], word(&c.inputs[5], 0));
            let mut m = MusicStateMachine::new();
            m.add_faction_music("a").unwrap();
            m.add_music_state("s", MusicStateParams::default()).unwrap();
            m.regions[0].states[0].name_hash = state_hash;
            m.regions[0].progress.state = Some(StateRef { region: 0, state: 0 });
            m.regions[0].held = (word(reg, 0x24) != 0).then(|| Progress { state: Some(StateRef { region: 0, state: 0 }), ..Progress::default() });
            m.regions[0].requested = word(reg, 0);
            m.regions[0].request_pending = reg[7] != 0;
            m.source_music = word(i, 0x88);
            m.source_entry_states = (0..i[0xA0] as usize).map(|k| word(i, 0x8C + 4 * k)).collect();
            let b = &mut m.source;
            b.queue = queue_from(&i[..0x80]);
            b.active_entry = (word(i, 0x80) != 0).then_some(0);
            b.resume_state = word(i, 0x9C);
            b.playlists = playlists_from(&i[0xA4..0x524]);
            b.active_playlist = (word(i, 0x524) != 0).then_some(3);
            b.listener = word(i, 0x528);
            b.cue = word(i, 0x52C);
            b.sent = i[0x530] != 0;
            b.playlist_time = f32::from_bits(word(i, 0x534));
            b.range_time = f32::from_bits(word(i, 0x538));
            b.last_state = word(i, 0x53C);
            b.in_range = i[0x540] != 0;
            let (had_playlist, had_entry, cue_before) = (b.active_playlist.is_some(), b.active_entry.is_some(), b.cue);
            let sent_before = b.sent;
            let at = (word(&c.inputs[7], 0) as i32 > 0).then(|| std::array::from_fn(|k| f32::from_bits(word(&c.inputs[8], 4 * k))));
            let mut rng = Lcg::new(word(&c.inputs[9], 0));
            let mut q = TestQueues::default();
            m.update_source_music(c.input_f32(1), 0, at, &mut |_| None, &mut q, &mut rng).unwrap();
            assert_posts(c, &q.posted);
            let b = &m.source;
            assert_eq!(u32::from(word(o, 0x80) != 0), u32::from(b.active_entry.is_some()), "case {} entry", c.index);
            assert_eq!(u32::from(word(o, 0x524) != 0), u32::from(b.active_playlist.is_some()), "case {} playlist", c.index);
            assert_eq!(
                [word(o, 0x88), word(o, 0x9C), word(o, 0x528), word(o, 0x52C), u32::from(o[0x530]), word(o, 0x534), word(o, 0x538), word(o, 0x53C), u32::from(o[0x540])],
                [m.source_music, b.resume_state, b.listener, b.cue, u32::from(b.sent), b.playlist_time.to_bits(), b.range_time.to_bits(), b.last_state, u32::from(b.in_range)],
                "case {} block words",
                c.index
            );
            assert_eq!(word(o, 0x134 + 0x2C), b.playlists[3].current, "case {} the playlist's current cue", c.index);
            assert_eq!(word(&c.outputs[1], 0), m.regions[0].requested, "case {} request word", c.index);
            assert_eq!(c.outputs[1][7], u8::from(m.regions[0].request_pending), "case {} pending byte", c.index);
            assert_eq!(word(&c.outputs[2], 0), rng.state, "case {} random state", c.index);
            if at.is_some() { listening += 1 } else { quiet += 1 }
            if had_playlist && cue_before != b.cue { picked += 1 }
            if !had_playlist && !sent_before && cue_before != 0 && b.sent { stopped += 1 }
            if had_entry && b.active_entry.is_none() { cleared += 1 }
        }
        assert!(listening > 0 && quiet > 0 && picked > 0 && stopped > 0 && cleared > 0, "{listening} {quiet} {picked} {stopped} {cleared}");
    }

    /// `0x00600790` against `MusicStateMachine::update_source_music` with GetTransform (`0x00665AF0`) answering true: the
    /// spec `00600790_pos.yaml` maps the entity tables the real function reads (handles 1..3 are records 0..2 of the array at
    /// `0x01194500`, their position at record `+0`), so the entering and leaving branches run. Compared: every word of the
    /// block the exe writes, with the two pointer words (`+0x80`, `+0x524`) as the address they hold, the region's request
    /// word and pending byte, the random state, and the command posted to the sound system, or that none is.
    #[test]
    fn fn_00600790_pos_update_source_music_transform_true() {
        let v = load(include_str!("../tests/fn_vectors/00600790_pos.vec"), "0x00600790");
        assert_eq!(v.cases.len(), 102);
        let (mut entered, mut left, mut resumed, mut no_playlist, mut in_range_rows) = (0, 0, 0, 0, 0);
        for c in &v.cases {
            let (i, o) = (&c.inputs[3], &c.outputs[0]);
            let (reg, state_hash) = (&c.inputs[4], word(&c.inputs[5], 0));
            let mut m = MusicStateMachine::new();
            m.add_faction_music("a").unwrap();
            m.add_music_state("s", MusicStateParams::default()).unwrap();
            m.regions[0].states[0].name_hash = state_hash;
            m.regions[0].progress.state = Some(StateRef { region: 0, state: 0 });
            m.regions[0].held = (word(reg, 0x24) != 0).then(|| Progress { state: Some(StateRef { region: 0, state: 0 }), ..Progress::default() });
            m.regions[0].requested = word(reg, 0);
            m.regions[0].request_pending = reg[7] != 0;
            m.source_music = word(i, 0x88);
            m.source_entry_states = (0..i[0xA0] as usize).map(|k| word(i, 0x8C + 4 * k)).collect();
            let b = &mut m.source;
            b.queue = queue_from(&i[..0x80]);
            b.active_entry = (word(i, 0x80) != 0).then(|| ((word(i, 0x80) - BLOCK) / 0x10) as usize);
            b.resume_state = word(i, 0x9C);
            b.playlists = playlists_from(&i[0xA4..0x524]);
            b.active_playlist = (word(i, 0x524) != 0).then(|| ((word(i, 0x524) - PLAYLISTS) / 0x30) as usize);
            b.listener = word(i, 0x528);
            b.cue = word(i, 0x52C);
            b.sent = i[0x530] != 0;
            b.playlist_time = f32::from_bits(word(i, 0x534));
            b.range_time = f32::from_bits(word(i, 0x538));
            b.last_state = word(i, 0x53C);
            b.in_range = i[0x540] != 0;
            let (entry_before, playlist_before) = (b.active_entry, b.active_playlist);
            let at = (word(&c.inputs[7], 0) as i32 > 0).then(|| std::array::from_fn(|k| f32::from_bits(word(&c.inputs[8], 4 * k))));
            let recs = &c.inputs[15];
            let mut rng = Lcg::new(word(&c.inputs[9], 0));
            let mut transform = |h: u32| -> Option<[f32; 3]> {
                (1..=3).contains(&h).then(|| std::array::from_fn(|k| f32::from_bits(word(recs, (h as usize - 1) * 0x38 + 4 * k))))
            };
            let mut q = TestQueues::default();
            m.update_source_music(c.input_f32(1), 0, at, &mut transform, &mut q, &mut rng).unwrap();
            assert_posts(c, &q.posted);
            let b = &m.source;
            assert_eq!(word(o, 0x80), b.active_entry.map_or(0, |e| BLOCK + 0x10 * e as u32), "case {} active entry", c.index);
            assert_eq!(word(o, 0x524), b.active_playlist.map_or(0, |p| PLAYLISTS + 0x30 * p as u32), "case {} playing playlist", c.index);
            assert_eq!(
                [word(o, 0x88), word(o, 0x9C), word(o, 0x528), word(o, 0x52C), u32::from(o[0x530]), word(o, 0x534), word(o, 0x538), word(o, 0x53C), u32::from(o[0x540])],
                [m.source_music, b.resume_state, b.listener, b.cue, u32::from(b.sent), b.playlist_time.to_bits(), b.range_time.to_bits(), b.last_state, u32::from(b.in_range)],
                "case {} block words",
                c.index
            );
            for (n, p) in b.playlists.iter().enumerate() {
                assert_eq!(word(o, 0xA4 + 0x30 * n + 0x2C), p.current, "case {} playlist {n} current cue", c.index);
            }
            assert_eq!(word(&c.outputs[1], 0), m.regions[0].requested, "case {} request word", c.index);
            assert_eq!(c.outputs[1][7], u8::from(m.regions[0].request_pending), "case {} pending byte", c.index);
            assert_eq!(word(&c.outputs[2], 0), rng.state, "case {} random state", c.index);
            if entry_before.is_none() && b.active_entry.is_some() {
                entered += 1;
            }
            if entry_before.is_some() && b.active_entry.is_none() && playlist_before.is_some() {
                left += 1;
            }
            if b.resume_state != word(i, 0x9C) {
                resumed += 1;
            }
            if entry_before.is_none() && b.active_entry.is_none() && at.is_some() && b.in_range {
                no_playlist += 1;
            }
            if b.in_range {
                in_range_rows += 1;
            }
        }
        assert!(entered > 0 && left > 0 && resumed > 0 && no_playlist > 0 && in_range_rows > 0, "{entered} {left} {resumed} {no_playlist} {in_range_rows}");
    }

    /// `0x006005A0` against `MusicStateMachine::reset_source_music`: every word it writes; everything else as it was.
    #[test]
    fn fn_006005a0_reset_source_music() {
        let v = load(include_str!("../tests/fn_vectors/006005a0.vec"), "0x006005a0");
        assert_eq!(v.cases.len(), 26);
        for c in &v.cases {
            let (i, o) = (&c.inputs[0], &c.outputs[0]);
            let mut m = MusicStateMachine::new();
            let b = m.source_block_mut();
            b.queue = queue_from(&i[..0x80]);
            b.playlists = playlists_from(&i[0xA4..0x524]);
            b.range_time = f32::from_bits(word(i, 0x538));
            let (queue, playlists, range_time) = (b.queue, b.playlists, b.range_time);
            m.reset_source_music();
            let b = m.source_block();
            assert_eq!([word(o, 0x80), word(o, 0x524)], [0, 0], "case {} entry and playlist", c.index);
            assert!(b.active_entry.is_none() && b.active_playlist.is_none());
            assert_eq!([word(o, 0x88), word(o, 0x8C), u32::from(o[0xA0])], [m.source_music(), m.source_entry_states()[0], m.source_entry_states().len() as u32], "case {} states", c.index);
            assert_eq!(word(o, 0x9C), b.resume_state, "case {} resume state", c.index);
            assert_eq!([word(o, 0x528), word(o, 0x52C), u32::from(o[0x530]), word(o, 0x534), word(o, 0x53C), u32::from(o[0x540])], [b.listener, b.cue, u32::from(b.sent), b.playlist_time.to_bits(), b.last_state, u32::from(b.in_range)], "case {} playing words", c.index);
            assert_eq!(word(o, 0x538), range_time.to_bits(), "case {}: +0x538 is not written", c.index);
            assert_eq!(b.range_time.to_bits(), range_time.to_bits());
            let bits = |q: &[SourceEntry; SOURCE_QUEUE_LEN]| q.map(|e| (e.handle, e.playlist, e.radius.to_bits(), e.flag));
            assert_eq!(bits(&b.queue), bits(&queue), "case {}: the queue is not written", c.index);
            assert_eq!(o[..0x80], i[..0x80]);
            for (n, p) in b.playlists.iter().enumerate() {
                let at = 0xA4 + n * 0x30;
                assert_eq!([word(o, at), word(o, at + 0x24)], [p.hash, p.count as u32], "case {} playlist {n}", c.index);
                assert_eq!((p.cues, p.delay.to_bits(), p.current), (playlists[n].cues, playlists[n].delay.to_bits(), playlists[n].current), "case {} playlist {n} untouched", c.index);
            }
        }
    }
}

/// What drives the source music, against the exe's own bytes: the block's constructor, the report reading with reports
/// waiting, and the calls of the frame update `0x00600240`.
#[cfg(test)]
mod fn_vectors_m_music_drive {
    use super::*;
    use mercs2_formats::fn_vectors::{End, RecordedArg, Vectors};
    use std::collections::VecDeque;

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// A stand-in for the engine's queues in a test: what was posted, and the reports handed out in order.
    #[derive(Default)]
    pub(super) struct TestQueues {
        pub(super) posted: Vec<EngineEvent>,
        waiting: VecDeque<CueReport>,
        readers: Vec<u32>,
    }

    impl SoundQueues for TestQueues {
        fn post(&mut self, command: EngineEvent) {
            self.posted.push(command);
        }

        fn take_command(&mut self, _: u32) -> Result<Option<EngineEvent>, String> {
            Err("the source music does not read commands".into())
        }

        fn post_report(&mut self, report: CueReport) {
            self.waiting.push_back(report);
        }

        fn take_report(&mut self, reader: u32) -> Result<Option<CueReport>, String> {
            self.readers.push(reader);
            Ok(self.waiting.pop_front())
        }
    }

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

    /// `0x005F9360` against `SourceMusicBlock::initial` and the machine's words: every word the constructor writes. The
    /// cue words of the playlists and the bytes `+0xD..+0x10` of a queue record are not written.
    #[test]
    fn fn_005f9360_source_block_constructor() {
        let v = load(include_str!("../tests/fn_vectors/005f9360.vec"), "0x005f9360");
        assert_eq!(v.cases.len(), 1);
        let o = &v.cases[0].outputs[0];
        let (b, m) = (SourceMusicBlock::initial(), MusicStateMachine::new());
        for (i, e) in b.queue.iter().enumerate() {
            let at = i * 0x10;
            assert_eq!([word(o, at), word(o, at + 4), word(o, at + 8), u32::from(o[at + 0xC])], [e.handle, e.playlist, e.radius.to_bits(), u32::from(e.flag)], "queue {i}");
        }
        assert!(b.active_entry.is_none() && b.active_playlist.is_none());
        assert_eq!([word(o, 0x80), word(o, 0x84), word(o, 0x524)], [0, b.report_reader, 0]);
        assert_eq!([word(o, 0x88), word(o, 0x8C), u32::from(o[0xA0])], [m.source_music(), m.source_entry_states()[0], m.source_entry_states().len() as u32]);
        assert_eq!(word(o, 0x9C), b.resume_state);
        for (i, p) in b.playlists.iter().enumerate() {
            let at = 0xA4 + i * 0x30;
            assert_eq!([word(o, at), word(o, at + 0x24), word(o, at + 0x28), word(o, at + 0x2C)], [p.hash, p.count as u32, p.delay.to_bits(), p.current], "playlist {i}");
        }
        assert_eq!(
            [word(o, 0x528), word(o, 0x52C), u32::from(o[0x530]), word(o, 0x534), word(o, 0x538), word(o, 0x53C), u32::from(o[0x540])],
            [b.listener, b.cue, u32::from(b.sent), b.playlist_time.to_bits(), b.range_time.to_bits(), b.last_state, u32::from(b.in_range)]
        );
    }

    /// `0x00600A80` against `SourceMusicBlock::drain_events` with reports waiting. The exe's queue is run as it is; the
    /// records it hands this reader are those, in order, that hold the reader's bit, while the reader's waiting count is
    /// above 0: they are what the port's queue interface is given. The block's words `+0x524..+0x544` are compared.
    #[test]
    fn fn_00600a80_queue_holding_reports() {
        let v = load(include_str!("../tests/fn_vectors/00600a80_queue.vec"), "0x00600a80");
        assert_eq!(v.cases.len(), 71);
        let (mut cleared, mut kept, mut twice) = (0, 0, 0);
        for c in &v.cases {
            let (handle, win) = (c.input_u32(1), &c.inputs[2]);
            let (head, recs, held) = (&c.inputs[3], &c.inputs[4], &c.inputs[5]);
            let reader = !handle;
            assert!(reader < 2, "case {}: reader {reader}", c.index);
            let count = word(head, 0);
            assert!(count <= 4, "case {}: count {count}", c.index);
            let pending = word(head, 8 + 4 * reader as usize) as i32;
            let waiting = (0..count as usize)
                .filter(|&i| held[i] & (1 << reader) != 0)
                .take(pending.max(0) as usize)
                .map(|i| CueReport::from_record(recs[0x14 * i..0x14 * i + 0x14].try_into().expect("one record")))
                .collect();
            let mut q = TestQueues { waiting, ..TestQueues::default() };
            let offered = q.waiting.len();
            let mut b = SourceMusicBlock::initial();
            b.report_reader = handle;
            b.listener = word(win, 4);
            b.cue = word(win, 8);
            b.sent = win[0xC] != 0;
            b.playlist_time = f32::from_bits(word(win, 0x10));
            let cue_before = b.cue;
            b.drain_events(&mut q).unwrap();
            assert!(q.waiting.is_empty(), "case {}: every waiting report is taken", c.index);
            assert_eq!(q.readers, vec![handle; offered + 1], "case {}: asked for this reader until none is left", c.index);
            // The whole window `+0x524..+0x544`: the input's, with the words the port holds after the drain.
            let mut want = win.clone();
            want[4..8].copy_from_slice(&b.listener.to_le_bytes());
            want[8..0xC].copy_from_slice(&b.cue.to_le_bytes());
            want[0xC] = u8::from(b.sent);
            want[0x10..0x14].copy_from_slice(&b.playlist_time.to_bits().to_le_bytes());
            assert_eq!(c.outputs[0], want, "case {} block words", c.index);
            if cue_before != b.cue { cleared += 1 } else if offered > 0 { kept += 1 }
            if offered > 1 { twice += 1 }
        }
        assert!(cleared > 0 && kept > 0 && twice > 0, "{cleared} {kept} {twice}");
    }

    /// `0x00600240` with its callees as recording stubs: it calls the source music (`0x00600790`) with the block, `dt` and
    /// the current region, then the region update (`0x00600F80`); before them, for a player whose record it holds, the
    /// action-level update (`0x006000A0`) exactly when `action_levels_due` says, and for a player without one the record
    /// insert (`0x00582C40`) and no action levels. `dt` in the registers the stubs do not capture is not compared.
    #[test]
    fn fn_00600240_calls_in_order() {
        const M: u32 = 0x0118_0000;
        let v = load(include_str!("../tests/fn_vectors/00600240.vec"), "0x00600240");
        assert_eq!(v.cases.len(), 47);
        let (mut due, mut not_due, mut inserted) = (0, 0, 0);
        for c in &v.cases {
            let (key, table) = (word(&c.inputs[3], 0), &c.inputs[6]);
            let current = word(&c.inputs[7], 0);
            assert!(current < 2, "case {}: region {current}", c.index);
            let found = (0..8).any(|i| word(table, i * 0x64) == key);
            let mut machine = MusicStateMachine::new();
            machine.add_faction_music("a").unwrap();
            machine.add_faction_music("b").unwrap();
            machine.current_region = current as usize;
            machine.lock_action_level_music(c.inputs[9][0] != 0);
            machine.regions[0].dynamic = c.inputs[10][0] != 0;
            machine.regions[1].dynamic = c.inputs[11][0] != 0;
            let calls = v.calls(c.index as usize, 0).expect("calls decode");
            let names: Vec<&str> = calls.iter().map(|k| k.stub.as_str()).collect();
            let mut want = Vec::new();
            if !found {
                want.push("insert");
                inserted += 1;
            } else if machine.action_levels_due() {
                want.push("levels");
                due += 1;
            } else {
                not_due += 1;
            }
            want.extend(["sources", "region"]);
            assert_eq!(names, want, "case {}", c.index);
            let words = |name: &str| -> Vec<u32> {
                let call = calls.iter().find(|k| k.stub == name).expect("called");
                call.args.iter().map(|a: &RecordedArg| a.word).collect()
            };
            let region = M + current * 0x119C;
            assert_eq!(words("sources"), [M + 0xD350, c.input_u32(2), region], "case {}: the source music's arguments", c.index);
            assert_eq!(words("region"), [region, M + 0xD8CC, M + 0xD350], "case {}: the region update's arguments", c.index);
        }
        assert!(due > 0 && not_due > 0 && inserted > 0, "{due} {not_due} {inserted}");
    }

    /// A machine whose region is in "explore", a source-music entry state, with a queued source in range and stood for.
    fn source_at_hand() -> MusicStateMachine {
        let mut m = MusicStateMachine::new();
        m.add_faction_music("pmc").unwrap();
        for name in ["explore", "club"] {
            m.add_music_state(name, MusicStateParams::default()).unwrap();
        }
        m.set_dynamic(false);
        m.set_source_music("club");
        m.add_source_music_entry_state("explore").unwrap();
        m.regions[0].progress.state = Some(StateRef { region: 0, state: 0 });
        m.regions[0].requested = pandemic_hash_m2("explore");
        m.regions[0].request_pending = false;
        let b = m.source_block_mut();
        b.queue_source(7, 9, 25.0);
        b.playlists[0] = Playlist { hash: 9, cues: [1, 2, 0, 0, 0, 0, 0, 0], count: 2, delay: 0.0, current: 0 };
        b.range_time = RANGE_TIME_LIMIT;
        b.in_range = true;
        m
    }

    /// The order of `0x00600240`: the source music runs first, so the region takes the state it asks for in the same
    /// frame, and its draw of a cue is made from the shared random state.
    #[test]
    fn update_sources_and_region_runs_the_sources_first() {
        let (dt, at) = (0.1, Some([0.0; 3]));
        let mut near = |_: u32| Some([0.0; 3]);

        let mut m = source_at_hand();
        let (mut q, mut rng) = (TestQueues::default(), Lcg::new(1));
        m.update_sources_and_region(dt, at, &mut near, &mut q, &mut rng).unwrap();
        assert_eq!(m.region_state_hash(0), Some(pandemic_hash_m2("club")));
        assert_eq!(q.posted.len(), 1);
        let mut drawn = Lcg::new(1);
        drawn.next_draw();
        assert_eq!(rng.state, drawn.state);

        // The other order leaves the region where it was for this frame.
        let mut late = source_at_hand();
        late.update_region(dt, &mut rng);
        late.update_source_music(dt, 0, at, &mut near, &mut q, &mut rng).unwrap();
        assert_eq!(late.region_state_hash(0), Some(pandemic_hash_m2("explore")));
    }
}

/// The removal of a source and the region update's redirect to the source music, against the exe's own bytes.
#[cfg(test)]
mod fn_vectors_m_sources_1 {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The addresses the specs give the source-music block and the region table.
    const BLOCK: u32 = 0x0119_0000;
    const REGION: u32 = 0x0118_0000;

    fn load(text: &str, function: &str, rows: usize) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        assert_eq!(v.cases.len(), rows, "rows");
        v
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// `0x006006E0` against `MusicStateMachine::remove_source`: the queue's bytes, the playing entry and playlist, the
    /// resume state and the region's request.
    #[test]
    fn fn_006006e0_remove_source() {
        let v = load(include_str!("../tests/fn_vectors/006006e0.vec"), "0x006006e0", 153);
        let (mut removed, mut stopped, mut absent) = (0, 0, 0);
        for c in &v.cases {
            let (queue, entry, playing, requested) = (&c.inputs[3], word(&c.inputs[4], 0), word(&c.inputs[6], 0), &c.inputs[7]);
            let mut m = MusicStateMachine::new();
            m.add_faction_music("a").unwrap();
            m.regions[0].requested = word(requested, 0);
            m.regions[0].request_pending = requested[7] != 0;
            for (i, e) in m.source.queue.iter_mut().enumerate() {
                let at = 0x10 * i;
                *e = SourceEntry { handle: word(queue, at), playlist: word(queue, at + 4), radius: f32::from_bits(word(queue, at + 8)), flag: queue[at + 0xC] };
            }
            m.source.active_entry = (entry != 0).then(|| ((entry - BLOCK) / 0x10) as usize);
            m.source.active_playlist = (playing != 0).then_some(0);
            m.source.resume_state = word(&c.inputs[5], 0);
            let before = m.source.clone();
            m.remove_source(0, c.input_u32(2));
            let b = &m.source;

            let mut want = queue.clone();
            for (i, e) in b.queue.iter().enumerate() {
                let at = 0x10 * i;
                want[at..at + 4].copy_from_slice(&e.handle.to_le_bytes());
                want[at + 4..at + 8].copy_from_slice(&e.playlist.to_le_bytes());
                want[at + 8..at + 0xC].copy_from_slice(&e.radius.to_bits().to_le_bytes());
                want[at + 0xC] = e.flag;
            }
            want.extend_from_slice(&b.active_entry.map_or(0, |a| BLOCK + 0x10 * a as u32).to_le_bytes());
            assert_eq!(c.outputs[0], want, "case {}: the queue and the playing entry", c.index);
            assert_eq!(c.output_u32(1), b.resume_state, "case {}: the resume state", c.index);
            assert_eq!(c.output_u32(2), if b.active_playlist.is_some() { playing } else { 0 }, "case {}: the playlist", c.index);
            let mut region = requested.clone();
            region[..4].copy_from_slice(&m.regions[0].requested.to_le_bytes());
            region[7] = u8::from(m.regions[0].request_pending);
            assert_eq!(c.outputs[3], region, "case {}: the region's request", c.index);
            removed += usize::from(b.queue != before.queue);
            stopped += usize::from(before.active_entry.is_some() && b.active_entry.is_none());
            absent += usize::from(b == &before);
        }
        assert!(removed > 0 && stopped > 0 && absent > 0, "{removed} {stopped} {absent}");
    }

    /// `0x00600F80`'s move to a requested state against `MusicStateMachine::update_region`, with dynamic music and the
    /// timers off: whether the region moves and to which state, and the state kept in `+0x9C` when the move is turned
    /// to the source music.
    #[test]
    fn fn_00600f80_redirect_part() {
        let v = load(include_str!("../tests/fn_vectors/00600f80.vec"), "0x00600f80", 161);
        let (mut turned, mut held, mut plain, mut stayed) = (0, 0, 0, 0);
        for c in &v.cases {
            let states = &c.inputs[3];
            let mut m = MusicStateMachine::new();
            m.add_faction_music("a").unwrap();
            for name in ["s0", "s1", "s2", "s3"] {
                m.add_music_state(name, MusicStateParams::default()).unwrap();
            }
            for (i, s) in m.regions[0].states.iter_mut().enumerate() {
                s.name_hash = word(states, 0x128 * i);
                s.params = MusicStateParams { p6: f32::from_bits(word(states, 0x128 * i + 0x118)), ..MusicStateParams::default() };
            }
            m.set_dynamic(false);
            m.regions[0].progress = Progress {
                state: Some(StateRef { region: 0, state: 0 }),
                stay: f32::from_bits(word(&c.inputs[8], 0)),
                picked: true,
                ..Progress::default()
            };
            m.regions[0].requested = word(&c.inputs[5], 0);
            m.orders = Orders::default();
            m.source_music = word(&c.inputs[10], 0);
            let n = c.inputs[13][0] as usize;
            assert!(n <= 4, "case {}: {n} entry states", c.index);
            m.source_entry_states = (0..n).map(|k| word(&c.inputs[11], 4 * k)).collect();
            m.source.resume_state = word(&c.inputs[12], 0);
            m.source.in_range = c.inputs[14][0] != 0;

            let mut rng = Lcg::new(1);
            m.update_region(0.0, &mut rng);

            let calls = v.calls(c.index as usize, 0).expect("calls decode");
            let moves: Vec<u32> = calls
                .iter()
                .map(|k| {
                    assert_eq!((k.stub.as_str(), k.args[0].word), ("move", REGION), "case {}", c.index);
                    (k.args[1].word - REGION) / 0x128
                })
                .collect();
            // A move made enters its state afresh, which picks its cue again and orders it played.
            let moved: Vec<u32> = m.orders.play.then(|| m.regions[0].progress.state.expect("a state").state as u32).into_iter().collect();
            assert_eq!(moves, moved, "case {}: the move", c.index);
            assert_eq!(c.output_u32(1), m.source.resume_state, "case {}: the resume state", c.index);
            assert_eq!(rng.state, 1, "case {}: nothing is drawn", c.index);
            if m.source.resume_state != word(&c.inputs[12], 0) {
                if moved.is_empty() { held += 1 } else { turned += 1 }
            } else if moved.is_empty() {
                stayed += 1;
            } else {
                plain += 1;
            }
        }
        assert!(turned > 0 && held > 0 && plain > 0 && stayed > 0, "{turned} {held} {plain} {stayed}");
    }
}

/// The deactivation and removal of a `MusicSource` object against the exe's own bytes, and what the source music does
/// for a region without a state.
#[cfg(test)]
mod fn_vectors_m_playlists {
    use std::collections::VecDeque;

    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    use super::*;

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    /// The first queue record, `M + 0xD350` with `M` at `0x01180000`.
    const QUEUE: u32 = 0x0118_D350;

    fn load(text: &str, function: &str, rows: usize) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        assert_eq!(v.cases.len(), rows, "rows");
        v
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// Where a case's inputs stand, in the order of the spec's arguments.
    struct At {
        current: usize,
        queue: usize,
        entry: usize,
        resume: usize,
        playing: usize,
        regions: [usize; 3],
    }

    /// The machine the case's words describe, `run` on it, and every captured word compared. Returns whether a queue
    /// record was taken out and whether the region was asked back.
    fn removal(c: &Case, at: &At, gate: bool, run: impl Fn(&mut MusicStateMachine)) -> (bool, bool) {
        let mut m = MusicStateMachine::new();
        m.set_gate(gate);
        m.current_region = word(&c.inputs[at.current], 0) as usize;
        assert!(m.current_region < 3, "case {}: region {}", c.index, m.current_region);
        let queue = &c.inputs[at.queue];
        m.source.queue = std::array::from_fn(|i| {
            let r = &queue[i * 0x10..];
            SourceEntry { handle: word(r, 0), playlist: word(r, 4), radius: f32::from_bits(word(r, 8)), flag: r[12] }
        });
        let entry = word(&c.inputs[at.entry], 0);
        m.source.active_entry = (entry != 0).then(|| ((entry - QUEUE) / 0x10) as usize);
        m.source.resume_state = word(&c.inputs[at.resume], 0);
        let playing = word(&c.inputs[at.playing], 0);
        m.source.active_playlist = (playing != 0).then_some(0);
        for (r, &i) in at.regions.iter().enumerate() {
            m.regions[r].requested = word(&c.inputs[i], 0);
            m.regions[r].request_pending = c.inputs[i][7] != 0;
        }
        let before = m.source.queue;

        run(&mut m);

        let b = &m.source;
        let mut want = queue.clone();
        for (i, e) in b.queue.iter().enumerate() {
            let o = i * 0x10;
            want[o..o + 4].copy_from_slice(&e.handle.to_le_bytes());
            want[o + 4..o + 8].copy_from_slice(&e.playlist.to_le_bytes());
            want[o + 8..o + 12].copy_from_slice(&e.radius.to_bits().to_le_bytes());
            want[o + 12] = e.flag;
        }
        want.extend_from_slice(&b.active_entry.map_or(0, |e| QUEUE + 0x10 * e as u32).to_le_bytes());
        assert_eq!(c.outputs[0], want, "case {}: the queue and the playing entry", c.index);
        assert_eq!(c.output_u32(1), b.resume_state, "case {}: the resume state", c.index);
        assert_eq!(c.output_u32(2), if b.active_playlist.is_some() { playing } else { 0 }, "case {}: the playlist", c.index);
        let mut asked_back = false;
        for (r, &i) in at.regions.iter().enumerate() {
            let out = &c.outputs[3 + r];
            assert_eq!(word(out, 0), m.regions[r].requested, "case {}: region {r} requested", c.index);
            assert_eq!(out[7], u8::from(m.regions[r].request_pending), "case {}: region {r} pending", c.index);
            assert_eq!(out[4..7], c.inputs[i][4..7], "case {}: region {r} bytes between", c.index);
            asked_back |= *out != c.inputs[i];
        }
        (before != b.queue, asked_back)
    }

    /// `0x0066DE20` against `MusicStateMachine::deactivate_source`; the row is the one the spec's pool holds for the key.
    #[test]
    fn fn_0066de20_deactivate_source() {
        let v = load(include_str!("../tests/fn_vectors/0066de20.vec"), "0x0066de20", 120);
        let at = At { current: 4, queue: 5, entry: 6, resume: 7, playing: 8, regions: [9, 10, 11] };
        let (mut removed, mut kept, mut asked, mut gated) = (0, 0, 0, 0);
        for c in &v.cases {
            let (key, gate) = (c.input_u32(0), c.inputs[1][0] != 0);
            let row = word(&c.inputs[13], 4) == key;
            let (taken, back) = removal(c, &at, gate, |m| m.deactivate_source(key, row));
            removed += usize::from(taken);
            kept += usize::from(!taken);
            asked += usize::from(back);
            gated += usize::from(row && !gate);
        }
        assert!(removed > 0 && kept > 0 && asked > 0 && gated > 0, "{removed} {kept} {asked} {gated}");
    }

    /// `0x005FE210`'s `MusicSource` part against `MusicStateMachine::remove_object_source`, with the byte `0x00DF67F4`
    /// set and clear. The specs' `SoundEffect` and `0x017BDEE8` pools hold no key.
    #[test]
    fn fn_005fe210_remove_object_source_music_part() {
        let v = load(include_str!("../tests/fn_vectors/005fe210.vec"), "0x005fe210", 120);
        let at = At { current: 4, queue: 5, entry: 6, resume: 7, playing: 8, regions: [9, 10, 11] };
        let (mut removed, mut kept, mut asked, mut ungated) = (0, 0, 0, 0);
        for c in &v.cases {
            let (key, gate) = (word(&c.inputs[2], 0), c.inputs[3][0] != 0);
            let row = word(&c.inputs[16], 4) == key;
            let (taken, back) = removal(c, &at, gate, |m| m.remove_object_source(key, row));
            removed += usize::from(taken);
            kept += usize::from(!taken);
            asked += usize::from(back);
            ungated += usize::from(taken && !gate);
        }
        assert!(removed > 0 && kept > 0 && asked > 0 && ungated > 0, "{removed} {kept} {asked} {ungated}");
    }

    /// Reports waiting for the source music, and nothing else.
    #[derive(Default)]
    struct Reports(VecDeque<CueReport>);

    impl SoundQueues for Reports {
        fn post(&mut self, command: EngineEvent) {
            panic!("no command is posted here: {command:?}");
        }
        fn take_command(&mut self, _: u32) -> Result<Option<EngineEvent>, String> {
            Err("no command is read here".into())
        }
        fn post_report(&mut self, report: CueReport) {
            self.0.push_back(report);
        }
        fn take_report(&mut self, _: u32) -> Result<Option<CueReport>, String> {
            Ok(self.0.pop_front())
        }
    }

    /// A region without a state is noted once, its reports are still taken; the action-level line is noted once a
    /// region.
    #[test]
    fn the_lines_of_a_frame_are_logged_once_a_region() {
        let mut m = MusicStateMachine::new();
        m.add_faction_music("a").unwrap();
        m.add_faction_music("b").unwrap();
        let (mut queues, mut rng) = (Reports::default(), Lcg::new(1));
        for region in [1, 1, 0, 1] {
            queues.post_report(CueReport { key: 1, cue: 2, category: 2, status: 1, handle: 3 });
            m.current_region = region;
            m.update_sources_and_region(0.1, None, &mut |_| None, &mut queues, &mut rng).unwrap();
            assert!(queues.0.is_empty(), "region {region}: the report is taken");
        }
        assert_eq!(m.told_no_state.iter().copied().collect::<Vec<_>>(), [0, 1]);
        assert_eq!(m.told_action_levels.iter().copied().collect::<Vec<_>>(), [0, 1]);
    }
}
