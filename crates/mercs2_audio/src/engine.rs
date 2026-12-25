//! `AudioEngine` — the engine-side facade the script bindings drive.
//!
//! This is the union of the Pg high-level umbrella (`PgSound::Update` **`FUN_005fa950`**) and the Pal
//! low-level umbrella (`PgSoundPlayer::Update` **`FUN_006073c0`**): it owns the sound DB, the voice
//! pool + software mixer, the category mixer, the bank manager, the dual-deck music machine, the VO
//! manager, and the listener set, and it exposes **real bodies** for the `Sound.*` (88) and `VO.*`
//! (11) Lua surface (audio_code_map.md §5, luacd 08_audio_presentation).
//!
//! ## Binding-wiring seam (how the Lua tables reach these bodies)
//! The `Sound`/`VO` luaL_Reg tables live in **`mercs2_script::bindings::{sound,vo}`**,
//! whose `install(&Lua, &SharedHost)` closures call the engine through the `mercs2_script::EngineHost`
//! trait — the script host never touches the engine directly (crate `mercs2_script` lib docs). This
//! crate does **not** edit `mercs2_script`. Instead:
//!   1. `mercs2_engine`'s `EngineHost` impl holds an [`AudioEngine`] (e.g. `Rc<RefCell<AudioEngine>>`).
//!   2. `EngineHost` gains audio methods (`sound_cue`, `sound_transition_music`, `vo_cue`, …) that
//!      forward 1:1 to the [`AudioEngine`] methods below.
//!   3. `bindings/sound.rs` / `bindings/vo.rs` `install` fills each `REQUIRED` cfunc with
//!      `b.real("CueSound", lua.create_function(|_, args| host.borrow_mut().sound_cue(..))?)?`.
//! Every method here is named to match its Lua binding so that mapping is mechanical. The 9 retail
//! `return 0` stubs (`SetSourceEnterMusic`, `AddFadeCategory`, …) stay faithful no-ops.

use std::collections::{HashMap, HashSet};

use mercs2_core::glam::Vec3;
use mercs2_core::random::Lcg;
use mercs2_formats::hash::pandemic_hash_m2;

use crate::backend::{AudioSink, NullSink};
#[cfg(feature = "device")]
use crate::backend::CpalSink;
use crate::banks::{BankKind, BankManager, CallbackId};
use crate::categories::{category_id, Categories};
use crate::automation::{pitched_rate, AutomationError, AutomationOutput, AutomationState};
use crate::emitter::Holder;
use crate::mixer::{Mixer, MixerConfig, PcmSource, SampleSource, SourceKey, Wave3d};
use crate::multitrack::{Automation, MultiTrackCue};
use crate::playback::{
    clamp01, Block, Instance, InstanceParams, InstanceWave, ListState, RunState, TrackPlayback,
};
use crate::decks::{MusicCues, MusicMarkers};
use crate::music::{
    command_request, player_case, post_reports, take_commands, CommandGate, CueReport, EngineEvent, MusicError,
    MusicStateMachine, MusicStateParams, PlayerCase, SoundQueues, SourceFrame,
};
use crate::sounddb::{CueEntry, SoundDb};
use crate::select::{self, PalRng, STATE_INIT};
use crate::soundbank::{Cue, CueBody, GroupForm, Soundbank, SoundbankError};
use crate::spatial::{ListenerSet, Listener};
use crate::stream::{StreamError, StreamTable, StreamedPcm, AUDIO_DIR};
use crate::unplayed::{Unplayed, UnplayedLog};
use crate::vo::{VoCue, VoEnd, VoLine, VoManager, VoPriority};
use crate::voice::{InstanceState, VoiceId, VoicePool, VoiceRequest};
use crate::wave::{DecodedClip, WaveError, Wavebank};

/// The not-played reason of a streamed wave the stream table has no entry left for (`0x02D70000`
/// returns −1 and the wave is not created).
const STREAM_TABLE_FULL: &str = "the stream table is full, so its streamed wave was not created";

/// The not-played reason of a sound that does not loop and was refused a wave when it was due (`0x00837830`).
const NO_WAVE: &str = "it was refused a wave: out of range, or every wave is held by a sound at least as important";

/// Why a cue did not resolve ([`AudioEngine::resolve_cue`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolveError {
    /// The soundbank the entry (or a cue sound) names is not resident.
    SoundbankNotResident(u32),
    /// The entry's cue index is past the soundbank's cue table.
    CueIndexOutOfRange { soundbank: u32, index: u32, cues: usize },
    /// The soundbank cue at the entry's index carries a different guid than the entry.
    GuidMismatch { entry: u32, soundbank_cue: u32 },
    /// A group index is past the soundbank's group table.
    GroupIndexOutOfRange { soundbank: u32, index: u16, groups: usize },
    /// A multi-track sound lists no entries, or a group lists no waves: the engine would index past
    /// the list.
    EmptyChoice { soundbank: u32, what: &'static str },
    /// A selection mode the engine picks nothing with (it knows 0, 1 and 2).
    SelectionMode { soundbank: u32, what: &'static str, mode: u8 },
    /// The wavebank a group wave names is not resident.
    WavebankNotResident(u32),
    /// A group wave's index is past the wavebank's record table.
    WaveIndexOutOfRange { wavebank: u32, index: u32, waves: usize },
}

impl std::fmt::Display for ResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ResolveError::SoundbankNotResident(h) => write!(f, "soundbank 0x{h:08X} is not resident"),
            ResolveError::CueIndexOutOfRange { soundbank, index, cues } => {
                write!(f, "cue index {index} is past soundbank 0x{soundbank:08X}'s {cues} cues")
            }
            ResolveError::GuidMismatch { entry, soundbank_cue } => write!(
                f,
                "sounddb entry 0x{entry:08X} lands on soundbank cue 0x{soundbank_cue:08X}"
            ),
            ResolveError::GroupIndexOutOfRange { soundbank, index, groups } => {
                write!(f, "group index {index} is past soundbank 0x{soundbank:08X}'s {groups} groups")
            }
            ResolveError::EmptyChoice { soundbank, what } => {
                write!(f, "a {what} in soundbank 0x{soundbank:08X} lists nothing to pick")
            }
            ResolveError::SelectionMode { soundbank, what, mode } => write!(
                f,
                "a {what} in soundbank 0x{soundbank:08X} has selection mode {mode}; the engine picks nothing"
            ),
            ResolveError::WavebankNotResident(h) => write!(f, "wavebank 0x{h:08X} is not resident"),
            ResolveError::WaveIndexOutOfRange { wavebank, index, waves } => {
                write!(f, "wave index {index} is past wavebank 0x{wavebank:08X}'s {waves} waves")
            }
        }
    }
}

/// One wave a group can play.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedWave {
    /// The wavebank.
    pub wavebank: u32,
    /// The record index in it.
    pub index: u32,
    /// The wave's selection weight in its group.
    pub weight: f32,
    /// The resident clip's hash.
    pub clip_hash: u32,
}

/// One group a sound can pick.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedChoice {
    /// The entry's selection weight (1.0 for a single-track cue's one choice).
    pub weight: f32,
    /// The soundbank holding the group.
    pub soundbank: u32,
    /// The group's index there.
    pub group_index: u16,
    /// The group's wave selection mode; `None` for a single-wave group.
    pub selection: Option<u8>,
    /// Every wave the group can play, each resident and decoded.
    pub waves: Vec<ResolvedWave>,
    /// What the group gives a sound instance at start (base volume, pitch, delay).
    pub instance: InstanceParams,
    /// The group's `+0x2C` wave loop count when multi-wave (0 for a single-wave group).
    pub loop_byte: u8,
    /// The group's `+0x14` byte is set: with an emitter, its instances play from the emitter's own
    /// (3D) source; otherwise from the shared 2D source (`FUN_00837830`, `0x008378A9`).
    pub positional: bool,
    /// The group's 3D parameters, which a positional instance's wave takes (`0x00837C08`).
    pub wave3d: Wave3d,
    /// The group's `+0x10` priority (`FUN_00837E10`).
    pub priority: f32,
}

/// One sound a cue fires.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedSound {
    /// The track it belongs to (0 for a single-track cue).
    pub track: usize,
    /// When it fires, in seconds after the cue starts.
    pub start_s: f32,
    /// `(selection mode, state slot)` for a multi-track sound; `None` for a single-track cue's one
    /// sound, which plays its one group.
    pub selection: Option<(u8, u8)>,
    /// The groups it can pick, in entry order.
    pub choices: Vec<ResolvedChoice>,
}

/// Everything a cue can play, fully resolved.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedCue {
    /// The soundbank holding the cue.
    pub soundbank: u32,
    /// The cue's index there.
    pub cue_index: u32,
    /// The cue's `+0x08` gain.
    pub gain: f32,
    /// The multi-track body, for its automation, loop counts, parameters and play probability.
    pub multitrack: Option<MultiTrackCue>,
    /// Every sound of every track.
    pub sounds: Vec<ResolvedSound>,
}

impl ResolvedCue {
    /// Every wave the cue can reach, in track / sound / choice / wave order (duplicates kept).
    pub fn waves(&self) -> impl Iterator<Item = &ResolvedWave> {
        self.sounds.iter().flat_map(|s| s.choices.iter().flat_map(|c| c.waves.iter()))
    }
}

/// A started cue ([`AudioEngine::cue_sound`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CueHandle(pub u32);

/// `0x5FABE0`: writes the game-pause value into the sound object and the sound player when the sound-enabled gate
/// (byte `[0xDF67F4]`) is non-zero, and does nothing when it is zero. `sound_pause` is the byte at `+0x30` of the
/// `PgSound` object, `player_pause` the player's pause byte (`[[0x1175FAC]+0x15C]`), `player_changed` the player's
/// change byte (`+0x15D`), which the write sets to 1 for `PgSoundPlayer::Update` to apply.
pub fn write_pause_bytes(
    sound_enabled: bool,
    paused: u8,
    sound_pause: &mut u8,
    player_pause: &mut u8,
    player_changed: &mut u8,
) {
    if sound_enabled {
        *sound_pause = paused;
        *player_pause = paused;
        *player_changed = 1;
    }
}

/// An emitter a positional cue plays through: its source holder ([`Holder`]). A cue started at a
/// position has its own; the cues started on one object share the object's
/// ([`AudioEngine::cue_sound_on_object`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EmitterId(pub u32);

/// An object's emitter record (`0x0047ADC0`, reached from `FUN_006035F0`, in `PgSoundPlayer`'s
/// record list): the object, its emitter, and the cues started on it, in start order.
struct ObjectEmitter {
    object: u64,
    emitter: u32,
    cues: Vec<ObjectCue>,
}

/// A cue link in an object's emitter record (`0x00593BA0`): link `+0x00` is the cue hash it was
/// started with (`mov [esi], edi` at `0x00593C39`, `edi` being the hash `FUN_00835A70` looked up),
/// link `+0x08` the started cue instance.
///
/// The link's held byte (`+0x07`) is [`ObjectCue::held`]: [`toggle_object_held`] (`0x00603E30`) flips it.
#[derive(Clone, Copy)]
pub struct ObjectCue {
    /// The cue hash (`+0x00`).
    pub cue: u32,
    /// The started cue instance (`+0x08`).
    pub handle: CueHandle,
    /// The held byte (`+0x07`): 1 once [`toggle_object_held`] paused the instance, 0 after it resumed it.
    pub held: bool,
}

/// A started cue that wants its end reported: what the exe keeps on its link, the report byte (`+0x0C`, set by
/// `0x00603CB5`) and the command's category (`+0x10`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReportedCue {
    pub handle: CueHandle,
    /// The key of the object it was started on; 0 for a cue with no object record.
    pub key: u32,
    pub cue: u32,
    pub category: u32,
}

/// `0x006036C0`'s walk of an object record's cue links (`0x00603727`..`0x00603882`): the links of cues gone or
/// finished (`playing` false) leave the record, in list order, and each that wants a report lists [`CueReport::of_end`]
/// with the record's object `key`.
pub fn drop_ended_cues(
    key: u32,
    cues: &mut Vec<ObjectCue>,
    reported: &mut Vec<ReportedCue>,
    playing: impl Fn(CueHandle) -> bool,
    listed: &mut Vec<CueReport>,
) {
    cues.retain(|link| {
        let keep = playing(link.handle);
        if !keep {
            if let Some(i) = reported.iter().position(|r| r.handle == link.handle) {
                let wanted = reported.remove(i);
                listed.push(CueReport::of_end(key, link.cue, wanted.category, link.handle.0));
            }
        }
        keep
    });
}

/// `0x00603E30` (called by `0x00607610`): for each cue link of an object's emitter record, in list order, whose hash is
/// `hash`: the link's held byte is read and `pausing` (the byte is zero) decided. A link whose handle is not negative
/// asks `pause(handle, arg)` to find the cue instance with that handle in the sound player's instance list and to
/// pause (`arg` low byte 1) or resume (0) it through `0x00835680`; `arg` is the word the exe pushes, the argument's
/// slot with its low byte replaced, so its upper three bytes are those of `hash`. When `pause` finds the instance
/// (returns `true`) the held byte becomes `pausing`; otherwise it is left as it was. An empty record (the exe's count
/// at `+0x10` or its first list node is empty) does nothing.
pub fn toggle_object_held(links: &mut [ObjectCue], hash: u32, mut pause: impl FnMut(CueHandle, u32) -> bool) {
    for link in links.iter_mut().filter(|l| l.cue == hash) {
        let pausing = !link.held;
        let arg = (hash & 0xFFFF_FF00) | u32::from(pausing);
        if (link.handle.0 as i32) >= 0 && pause(link.handle, arg) {
            link.held = pausing;
        }
    }
}

/// `0x0083C500`: the start seconds of a multi-track cue's first track. Its caller `0x008359C0` sets any cue's start
/// seconds: a multi-track cue (`+0x15E` bit 2) comes here with the track at `+0x11C`; a single-track cue writes its
/// instance (`+0x10`) when it has one and `+0x14` otherwise. Here the track's `+0xBC` takes `seconds`; a track holding
/// an instance (its count at `+0xB4` is non-zero) also writes them to the first instance's `+0x7C` (`instance`) and,
/// when that instance has a wave (`+0x30`), calls the wave's vtable slot `+0x88` with them (`wave_set`). That slot
/// (`0x0083AC40`) sets the wave's `+0x58`, which its position getter `0x0083AC00` adds. The value reaches that call
/// through the x87 stack, so a signalling NaN arrives quiet. Returns `true`.
///
/// The game reaches `0x008359C0` only from the music decks (`0x0082EB40`). A deck seeks a cue it made held, which
/// holds no instance, and [`MusicCues::seek`] stores the value for that case. The first transition of a run seeks its
/// cue a second time after releasing it: before the cue update in the same frame, unless the decks are paused then.
pub fn set_track_start(start_s: &mut f32, instance: Option<TrackInstance<'_>>, seconds: f32) -> bool {
    *start_s = seconds;
    if let Some(TrackInstance { start, wave_set }) = instance {
        *start = seconds;
        if let Some(set) = wave_set {
            set(if seconds.is_nan() { f32::from_bits(seconds.to_bits() | 0x0040_0000) } else { seconds });
        }
    }
    true
}

/// The instance a multi-track cue's track holds (`0x0083C500`).
pub struct TrackInstance<'a> {
    /// The instance's `+0x7C`.
    pub start: &'a mut f32,
    /// The wave's vtable slot `+0x88`, when the instance has a wave (`+0x30`).
    pub wave_set: Option<&'a mut dyn FnMut(f32)>,
}

/// What `0x005FAB20` calls, in the order it calls them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundResetStep {
    /// `0x006034B0(sound_5c, 0.0, 1)`: the object cues walk, with the word at the sound object's `+0x5C`.
    ObjectCues { sound_5c: u32 },
    /// `0x0082FBF0` with `eax` the word at `+4` of the Pal engine (`[0x011763FC]`) and 1 on the stack.
    PalSources { pal_4: u32 },
    /// `0x00600350` with `esi` the word at the sound object's `+0x48`.
    MusicDecks { sound_48: u32 },
    /// `0x00607360` with `esi` the sound player (`[0x01175FAC]`).
    Player,
    /// `0x006060E0` with the sound system object (`[0x01175FA8]`) on the stack.
    System,
}

/// The words `0x005FAB20` hands its callees from the sound object and the Pal engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SoundResetWords {
    /// The sound object's `+0x5C`.
    pub sound_5c: u32,
    /// The Pal engine's `+4`.
    pub pal_4: u32,
    /// The sound object's `+0x48`.
    pub sound_48: u32,
}

/// `0x005FAB20` (callers `0x004BCE2F`, `0x004C0839`): the sound reset. With the sound-enabled gate (`[0x00DF67F4]`)
/// zero it does nothing. Otherwise it makes the calls [`SoundResetStep::ObjectCues`], [`SoundResetStep::PalSources`],
/// [`SoundResetStep::MusicDecks`], [`SoundResetStep::Player`] through `step`, then writes the bank manager
/// (`[0x01175F9C]`, `bank`): the dword `0x37750257` at `+0`, zero bytes at `+4`, `+0x724`, `+0x8B4` and `+0x10B8`, the
/// dword 0 at `+0x818` and the dword 1 at `+0x81C` and `+0x820`. With the system object (`[0x01175FA8]`, `system`) holding
/// a non-zero byte at `+0xA1` and 1 at `+0xA4`, the player's dword at `+0x1A0` becomes 1 and the system's `+0xA4`
/// becomes 2. A zero byte at the system's `+0x30` then makes the call [`SoundResetStep::System`]; the system's byte
/// `+0xA0` becomes 1.
pub fn reset_sound(
    sound_enabled: bool,
    words: SoundResetWords,
    bank: &mut [u8],
    system: &mut [u8],
    player: &mut [u8],
    mut step: impl FnMut(SoundResetStep),
) {
    fn put(b: &mut [u8], at: usize, v: u32) {
        b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    if !sound_enabled {
        return;
    }
    step(SoundResetStep::ObjectCues { sound_5c: words.sound_5c });
    step(SoundResetStep::PalSources { pal_4: words.pal_4 });
    step(SoundResetStep::MusicDecks { sound_48: words.sound_48 });
    step(SoundResetStep::Player);
    put(bank, 0, 0x3775_0257);
    bank[0x4] = 0;
    bank[0x724] = 0;
    put(bank, 0x818, 0);
    put(bank, 0x81C, 1);
    put(bank, 0x820, 1);
    bank[0x8B4] = 0;
    bank[0x10B8] = 0;
    if system[0xA1] != 0 && u32::from_le_bytes([system[0xA4], system[0xA5], system[0xA6], system[0xA7]]) == 1 {
        put(player, 0x1A0, 1);
        put(system, 0xA4, 2);
    }
    if system[0x30] == 0 {
        step(SoundResetStep::System);
    }
    system[0xA0] = 1;
}

/// Why a cue did not start.
#[derive(Clone, Debug, PartialEq)]
pub enum CueError {
    /// No sounddb entry matches the cue id.
    Unknown(u32),
    /// The chain does not resolve.
    Resolve(ResolveError),
    /// The cue's automation cannot be played ([`crate::automation`]).
    Automation(AutomationError),
    /// The cue has more curves than events: `FUN_00839db0`, looking for a kind-9 event to give each
    /// wave its filter, scans the first `curves` event slots, so it would read past the event table.
    FilterScan {
        /// The cue's event count.
        events: usize,
        /// The cue's curve count.
        curves: usize,
    },
    /// A child cue a kind-7 record names cannot be played.
    Child {
        /// The child cue's guid.
        cue: u32,
        /// Why.
        error: Box<CueError>,
    },
    /// The pool the start takes from is empty: no cue instance ([`AudioEngine::CUE_CAPACITY`]) or, for an explicit
    /// sample source, no voice.
    Outranked,
}

impl std::fmt::Display for CueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CueError::Unknown(id) => write!(f, "cue 0x{id:08X} is not in the sound database"),
            CueError::Resolve(e) => write!(f, "{e}"),
            CueError::Automation(e) => write!(f, "{e}"),
            CueError::FilterScan { events, curves } => write!(
                f,
                "the cue has {curves} curves but {events} events; FUN_00839db0's filter scan would read past the event table"
            ),
            CueError::Child { cue, error } => write!(f, "child cue 0x{cue:08X}: {error}"),
            CueError::Outranked => write!(f, "no cue instance or voice is free"),
        }
    }
}

impl std::error::Error for CueError {}

/// One started cue (the engine's cue instance).
struct Playback {
    handle: CueHandle,
    resolved: ResolvedCue,
    /// Voice request template (priority, category, 3D).
    req: VoiceRequest,
    /// Where it was started (a child cue starts at its parent's position).
    position: Option<Vec3>,
    /// Cue-local parameter values supplied at start.
    params: HashMap<u32, f32>,
    /// An explicit-source cue: its one voice, left alone.
    direct: Option<VoiceId>,
    /// The run state (`+0x164`).
    state: RunState,
    /// Single-track: the instance slot state (`+0x08`: 0 start, 1 releasing, 2 done) and instance.
    single_state: u8,
    single: Option<Instance>,
    /// Multi-track: loop count left (`+0x15D`), time (`+0x154`), event-table automation and its
    /// latest output (`+0x3C`..`+0x9D`), tracks, and the child cue (`+0x150`).
    loop_count: u8,
    cue_time: f32,
    cue_automation: AutomationState,
    cue_last: AutomationOutput,
    tracks: Vec<TrackPlayback>,
    child: Option<CueHandle>,
    /// The cue (and track, for a track's child) that started it.
    parent: Option<(CueHandle, Option<usize>)>,
    /// The emitter its positional instances mix through: its own for a cue the game starts, its
    /// parent's for a child cue (`FUN_0082e930` passes the parent's `+0x118` / `+0xC8`).
    emitter: u32,
    /// What a music deck sets on it.
    control: CueControl,
}

/// The instance of a started cue that holds voice `id`, with the cue's guid: the single-track instance or one of the
/// tracks' instances. An explicit-source cue's direct voice has none.
fn owner_of(playbacks: &[Playback], id: VoiceId) -> Option<(u32, &Instance)> {
    playbacks.iter().find_map(|pb| {
        let tracks = pb.tracks.iter().flat_map(|t| t.sounds.instances.iter());
        pb.single.iter().chain(tracks).find(|i| i.voice == Some(id)).map(|i| (pb.req.cue_guid, i))
    })
}

/// [`owner_of`], mutably.
fn owner_mut(playbacks: &mut [Playback], id: VoiceId) -> Option<(u32, &mut Instance)> {
    playbacks.iter_mut().find_map(|pb| {
        let cue = pb.req.cue_guid;
        let tracks = pb.tracks.iter_mut().flat_map(|t| t.sounds.instances.iter_mut());
        pb.single.iter_mut().chain(tracks).find(|i| i.voice == Some(id)).map(|i| (cue, i))
    })
}

/// The controls a music deck has over its cue ([`MusicCues`]); any other cue keeps the defaults.
#[derive(Clone, Copy, Debug)]
struct CueControl {
    /// Not yet released (`+0x164` = 0): zero on a new cue (`0x00834AD0`), left by the release (`0x008354E0`) and by
    /// a stop (`0x00835720`). The cue update makes no instance for it.
    unreleased: bool,
    /// Paused (`+0x15E` bit 0): clear on a new cue, written by the pause and resume `0x00835680` alone. The cue
    /// update (`0x00835060`) skips the cue.
    paused: bool,
    /// `+0x158`: below 1 it multiplies the cue's volume.
    level: f32,
    /// `+0x14` (a multi-track cue's first track's `+0xBC`): the seconds its first wave starts at.
    start_s: f32,
}

impl Default for CueControl {
    fn default() -> Self {
        CueControl { unreleased: false, paused: false, level: 1.0, start_s: 0.0 }
    }
}

impl CueControl {
    /// The volume `FUN_00835060` passes on: the cue's own, under its level.
    fn volume(&self, own: f32) -> f32 {
        if self.level < 1.0 {
            self.level * own
        } else {
            own
        }
    }
}

/// How starting a kind-7 child cue ended ([`AudioEngine::start_child`]).
enum ChildStart {
    Started(CueHandle),
    /// The cue start failed (`FUN_00834ad0` returns 0): the parent's completion callback has run.
    Failed,
    /// No cue instance was free: `0x0082E960` answers −1 without calling the callback, so the parent finishes the
    /// child at its next update.
    NoInstance,
}

impl ChildStart {
    fn handle(&self) -> Option<CueHandle> {
        match self {
            ChildStart::Started(handle) => Some(*handle),
            ChildStart::Failed | ChildStart::NoInstance => None,
        }
    }
}

/// `FUN_00835910`: whether a cue loops for ever. A multi-track cue (`+0x15E` bit 2, which
/// `FUN_00834AD0` sets from the soundbank cue's form byte `+0x05`) does when its loop count
/// (`+0x15D`) is `0xFF`, or when one of its tracks (`+0x11C`, `+0x15C` of them) has loop count
/// `+0xD5` = `0xFF` or holds an instance whose group loop count `+0x80` is `0xFF`. A single-track
/// cue does only when its instance (`+0x10`, none before its first frame) has `+0x80` = `0xFF`
/// (`0x00835982`: the cue's `+0x15D` result is overwritten).
fn loops_forever(pb: &Playback) -> bool {
    const FOREVER: u8 = 0xFF;
    match pb.resolved.multitrack {
        Some(_) => {
            pb.loop_count == FOREVER
                || pb.tracks.iter().any(|t| {
                    t.loop_count == FOREVER || t.sounds.instances.iter().any(|i| i.loop_count == FOREVER)
                })
        }
        None => pb.single.is_some_and(|i| i.loop_count == FOREVER),
    }
}

impl std::error::Error for ResolveError {}

/// Library version reported by `Sound._GetLibVersion` (`FUN_005e4300` → `DAT_00dfdb4c` = 12.0).
pub const SOUND_LIB_VERSION: f32 = 12.0;

/// What the engine holds for its sounds at one moment ([`AudioEngine::held`]). Everything but
/// `free_stream_nodes` is zero once every cue has ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
    /// Started cues.
    pub cues: usize,
    /// Their sound instances.
    pub instances: usize,
    /// Voice slots in use.
    pub voices: usize,
    /// Waves held.
    pub waves: usize,
    /// The mixer's sources.
    pub sources: usize,
    /// The mixer's emitters.
    pub emitters: usize,
    /// Emitter holders.
    pub holders: usize,
    /// Object emitter records.
    pub objects: usize,
    /// Stream reads queued or in flight.
    pub queued_reads: usize,
    /// Stream region nodes free, of [`crate::stream::REGION_NODES`].
    pub free_stream_nodes: usize,
}

/// The audio engine facade.
pub struct AudioEngine {
    /// The parsed cue/wave catalog (`sounddb`, `FUN_00835b80`).
    pub sounddb: SoundDb,
    /// Software voice pool + priority-steal + 16-state FSM.
    pub pool: VoicePool,
    /// The software mixer (headless int16 renderer).
    pub mixer: Mixer,
    /// Per-category volume/pitch + master duck.
    pub categories: Categories,
    /// Sound/wave bank load state machine.
    pub banks: BankManager,
    /// The tables each served request made resident, `(type hash, table bank hash)`, for its unload.
    bank_tables: HashMap<(u32, BankKind), Vec<(u32, u32)>>,
    /// The dynamic music ([`crate::music`]).
    pub music: MusicStateMachine,
    /// The MusicMarkers and MusicTransitions tables the scripts hold loaded: type hash and name.
    music_tables: [Option<(u32, String)>; 2],
    /// VO arbitration.
    pub vo: VoManager,
    /// 3D listeners.
    pub listeners: ListenerSet,
    /// The listener record UpdateListeners keeps (`[0x015386C0]+0x18`): position and quaternion, `None`
    /// before the first camera reached it.
    listener_record: Option<(Vec3, [f32; 4])>,
    /// `Sound.LockListenerPosition` (`[0x015386C0]+0x50`).
    listener_locked: bool,
    /// Resident soundbanks keyed by bank hash — the first hop of the cue chain (`sounddb` entry →
    /// soundbank cue → group).
    soundbanks: HashMap<u32, Soundbank>,
    /// Resident wavebanks keyed by bank hash — the last hop (group wave → decoded clip).
    wavebanks: HashMap<u32, Wavebank>,
    /// Every sound asked for that did not play ([`crate::unplayed`]).
    unplayed: UnplayedLog,
    /// The sound random generator ([`crate::select`]).
    rng: PalRng,
    /// Per-group wave selection state, `(soundbank, group index)`, starting at `0xFFFFFFFF`.
    group_state: HashMap<(u32, u16), u32>,
    /// Per-cue sound selection state, `(soundbank, cue index, slot)`, starting at `0xFFFFFFFF`.
    slot_state: HashMap<(u32, u32, u8), u32>,
    /// Started cues, in start order.
    playbacks: Vec<Playback>,
    /// Emitter source holders by emitter key ([`EmitterId`]).
    holders: HashMap<u32, Holder>,
    /// Object emitter records, in creation order (the order `FUN_006034B0` walks them).
    objects: Vec<ObjectEmitter>,
    /// The started cues that want their end reported ([`Self::perform_command`]).
    reported: Vec<ReportedCue>,
    /// The sound player's list of cue reports not yet posted (`+0x154`, `+0x158`).
    cue_reports: Vec<CueReport>,
    /// The next cue handle.
    next_handle: u32,
    /// Global parameter values (the Pal global table); an absent one reads −1.0, as in the engine.
    global_params: HashMap<u32, f32>,
    /// Device sink (headless [`NullSink`] by default).
    sink: Box<dyn AudioSink>,
    /// True once a real output device is attached ([`attach_output_device`](Self::attach_output_device)).
    has_device: bool,
    /// Real-time pump accumulator (fractional frames owed to the sink since the last render).
    pump_accum: f64,
    /// System pause (`Sound.SetSystemPause`) — freezes the runtime-sound submit pass.
    paused: bool,
    /// The sound player's pause byte `[[0x1175FAC]+0x15C]` (`0x5FABE0`): the game's time stands.
    game_paused: bool,
    /// The object cues that pause held (`+7` of each instance, `0x6BF210`).
    game_held: Vec<CueHandle>,
    /// Survival-mode flag (`Sound.SetSurvivalMode`).
    survival: bool,
    /// The stream file table `Sound.OpenStreamFile` fills ([`crate::stream`]).
    streams: StreamTable,
}

impl Default for AudioEngine {
    fn default() -> Self {
        AudioEngine::new(MixerConfig::default())
    }
}

impl AudioEngine {
    /// The number of cue instances: `0x60`, the word `FUN_006067B0` writes at `+0x04` of the engine-init descriptor
    /// (`0x00606892`). `FUN_00833950` stores it at the instance allocator's `+0xFE`, `FUN_00833E80` builds that many
    /// cue instances onto its `+0x1C` ring (`0x00833F18`..`0x00833FAB`), and the cue start `0x0082E960` pops one.
    /// With the ring empty it answers −1 (`0x0082EA30`) and nothing starts. A cue holds its instance from its start
    /// until the cue walk finds it done (`0x0082EEC1`..`0x0082EF43`).
    pub const CUE_CAPACITY: usize = 0x60;

    /// A fresh engine with the given mixer config and a default voice pool, running headless.
    pub fn new(cfg: MixerConfig) -> AudioEngine {
        AudioEngine {
            sounddb: SoundDb::default(),
            pool: VoicePool::new(VoicePool::DEFAULT_CAPACITY),
            mixer: Mixer::new(cfg),
            categories: Categories::default(),
            banks: BankManager::new(),
            bank_tables: HashMap::new(),
            music: MusicStateMachine::new(),
            music_tables: [None, None],
            vo: VoManager::new(),
            listeners: ListenerSet::default(),
            listener_record: None,
            listener_locked: false,
            soundbanks: HashMap::new(),
            wavebanks: HashMap::new(),
            unplayed: UnplayedLog::default(),
            rng: PalRng::new(clock_seed()),
            group_state: HashMap::new(),
            slot_state: HashMap::new(),
            playbacks: Vec::new(),
            holders: HashMap::new(),
            objects: Vec::new(),
            reported: Vec::new(),
            cue_reports: Vec::new(),
            next_handle: 1,
            global_params: HashMap::new(),
            sink: Box::new(NullSink {
                sample_rate: cfg.sample_rate,
                channels: cfg.channels,
            }),
            has_device: false,
            pump_accum: 0.0,
            paused: false,
            game_paused: false,
            game_held: Vec::new(),
            survival: false,
            streams: StreamTable::default(),
        }
    }

    // ---- device output + real-time pump -----------------------------------------------------------

    /// Open the default output device and route the mixer to it (the DirectSound-secondary-buffer
    /// analog). The mixer is rebuilt to the **device's own rate/channels** so its int16 frames feed the
    /// stream with no format mismatch; per-voice resampling ([`PcmSource::with_rate`]) handles each
    /// clip's native rate → this mixer rate. Returns `false` (staying headless on [`NullSink`]) when no
    /// device is present — never a hard failure, never behind a build flag. Call once at startup, before
    /// any voice is attached.
    #[cfg(feature = "device")]
    pub fn attach_output_device(&mut self) -> bool {
        match CpalSink::try_default() {
            Ok(sink) => {
                let rate = sink.sample_rate();
                let channels = sink.channels().max(1);
                self.set_output_format(rate, channels);
                self.sink = Box::new(sink);
                self.has_device = true;
                true
            }
            Err(_) => false,
        }
    }

    /// Decode-only build (`device` off — the headless WAD CLIs, which never open a device). Same
    /// contract as the "no device present" path above: stay on [`NullSink`], report `false`, never a
    /// hard failure. The engine and the game always compile with `device`, so they never see this.
    #[cfg(not(feature = "device"))]
    pub fn attach_output_device(&mut self) -> bool {
        false
    }

    /// Rebuild the mixer at a new output format (drops any attached sources — call before playback).
    pub fn set_output_format(&mut self, sample_rate: u32, channels: usize) {
        self.mixer = Mixer::new(MixerConfig { sample_rate, channels: channels.max(1) });
    }

    /// Whether a real output device is attached.
    pub fn has_device(&self) -> bool {
        self.has_device
    }

    /// Real-time producer: render exactly the frames that elapsed in `dt` and submit them to the sink,
    /// keeping a device's ring fed at wall-clock rate. With no device the same frames go to the
    /// discarding [`NullSink`]: a wave ends, and a VO line calls back, only as the mix consumes it. A
    /// long stall is capped at 250 ms of catch-up so a hitch does not burst-render a huge block. This is
    /// the frame-loop analog of the exe's 45 ms mixer thread.
    pub fn pump(&mut self, dt: f32) {
        let rate = self.mixer.config().sample_rate as f64;
        self.pump_accum += (dt as f64).max(0.0) * rate;
        let max_frames = (rate * 0.25) as usize; // 250 ms catch-up cap
        let mut frames = self.pump_accum as usize;
        if frames == 0 {
            return;
        }
        if frames > max_frames {
            frames = max_frames;
            self.pump_accum = 0.0;
        } else {
            self.pump_accum -= frames as f64;
        }
        let _ = self.render(frames); // render() mixes + submits to the sink
    }

    // ---- resident banks (LoadSoundBank / LoadWaveBank payloads) ----------------------------------

    /// Decode a `wavebank` body (`Sound.LoadWaveBank`) and hold it resident under its bank hash.
    /// Returns the number of clips that carry decoded samples (a streamed bank's clips carry none; the
    /// slots still exist so a group's wave index lands on them). A body outside the measured layout is
    /// refused whole.
    pub fn load_wavebank(&mut self, body: &[u8]) -> Result<usize, WaveError> {
        let bank = Wavebank::parse(body)?;
        let audible = bank.clips.iter().filter(|c| !c.samples.is_empty()).count();
        self.register_wavebank(bank);
        Ok(audible)
    }

    /// Parse a `soundbank` body (`Sound.LoadSoundBank`) and hold it resident under its bank hash.
    /// Returns its cue count.
    pub fn load_soundbank(&mut self, body: &[u8]) -> Result<usize, SoundbankError> {
        let bank = Soundbank::parse(body)?;
        let cues = bank.cues.len();
        self.insert_soundbank(bank);
        Ok(cues)
    }

    /// `0x0082F5E0`: a soundbank joins the end of the engine's soundbank list (its selection states are
    /// allocated by `0x0082E370` on the way in); the exe answers the bank hash the body repeats at `+0x0C`.
    fn insert_soundbank(&mut self, bank: Soundbank) -> u32 {
        // A (re)loaded bank starts with fresh selection state, as the engine allocates it per load.
        self.group_state.retain(|(b, _), _| *b != bank.bank_hash);
        self.slot_state.retain(|(b, _, _), _| *b != bank.bank_hash);
        let hash = bank.bank_hash;
        self.soundbanks.insert(hash, bank);
        hash
    }

    /// Number of resident wave clips across every resident wavebank.
    pub fn resident_wave_count(&self) -> usize {
        self.wavebanks.values().map(|b| b.clips.len()).sum()
    }

    /// Reseed the sound random generator. The engine seeds it once from its tick counter, so its
    /// picks differ every run; a fixed seed makes this engine's picks reproducible.
    pub fn set_rng_seed(&mut self, seed: u32) {
        self.rng = PalRng::new(seed);
    }

    /// Everything a cue can play: `sounddb` entry → its soundbank's cue → every sound of every track
    /// (a single-track cue is one sound) → every group the sound can pick → every wave the group can
    /// play → the resident decoded clip. Fails, naming the reason, unless every path resolves.
    pub fn resolve_cue(&self, cue: &CueEntry) -> Result<ResolvedCue, ResolveError> {
        let bank = self.find_soundbank(cue.bank_hash).ok_or(ResolveError::SoundbankNotResident(cue.bank_hash))?;
        let sb_cue = bank.cues.get(cue.cue_index as usize).ok_or(ResolveError::CueIndexOutOfRange {
            soundbank: cue.bank_hash,
            index: cue.cue_index,
            cues: bank.cues.len(),
        })?;
        if sb_cue.guid != cue.guid {
            return Err(ResolveError::GuidMismatch { entry: cue.guid, soundbank_cue: sb_cue.guid });
        }
        let sounds = match &sb_cue.body {
            CueBody::SingleTrack { soundbank, group_index, .. } => vec![ResolvedSound {
                track: 0,
                start_s: 0.0,
                selection: None,
                choices: vec![self.resolve_choice(*soundbank, *group_index, 1.0)?],
            }],
            CueBody::MultiTrack(m) => {
                let mut sounds = Vec::new();
                for (t, track) in m.tracks.iter().enumerate() {
                    for s in &track.sounds {
                        if s.entries.is_empty() {
                            return Err(ResolveError::EmptyChoice { soundbank: cue.bank_hash, what: "sound" });
                        }
                        if s.selection > 2 {
                            return Err(ResolveError::SelectionMode {
                                soundbank: cue.bank_hash,
                                what: "sound",
                                mode: s.selection,
                            });
                        }
                        let choices = s
                            .entries
                            .iter()
                            .map(|e| self.resolve_choice(e.soundbank, e.group_index, e.weight))
                            .collect::<Result<_, _>>()?;
                        sounds.push(ResolvedSound {
                            track: t,
                            start_s: s.start_s,
                            selection: Some((s.selection, s.slot)),
                            choices,
                        });
                    }
                }
                sounds
            }
        };
        let multitrack = match &sb_cue.body {
            CueBody::MultiTrack(m) => Some(m.clone()),
            CueBody::SingleTrack { .. } => None,
        };
        Ok(ResolvedCue { soundbank: cue.bank_hash, cue_index: cue.cue_index, gain: sb_cue.gain, multitrack, sounds })
    }

    fn resolve_choice(&self, soundbank: u32, group_index: u16, weight: f32) -> Result<ResolvedChoice, ResolveError> {
        let bank = self.find_soundbank(soundbank).ok_or(ResolveError::SoundbankNotResident(soundbank))?;
        let group = bank.groups.get(group_index as usize).ok_or(ResolveError::GroupIndexOutOfRange {
            soundbank,
            index: group_index,
            groups: bank.groups.len(),
        })?;
        let (selection, instance, loop_byte) = match &group.form {
            GroupForm::Single { gain, unknown_30, .. } => {
                (None, InstanceParams::Single { volume: *gain, pitch: *unknown_30 }, 0)
            }
            GroupForm::Multi(m) => {
                if m.selection > 2 {
                    return Err(ResolveError::SelectionMode { soundbank, what: "group", mode: m.selection });
                }
                let f = m.floats_4c;
                (
                    Some(m.selection),
                    InstanceParams::Multi {
                        pitch_lo: f[4],
                        pitch_hi: f[5],
                        volume_lo: f[1],
                        volume_hi: f[2],
                        delay_a: m.unknown_3c,
                        delay_b: m.unknown_40,
                    },
                    m.byte_2c,
                )
            }
        };
        if group.waves().is_empty() {
            return Err(ResolveError::EmptyChoice { soundbank, what: "group" });
        }
        let waves = group
            .waves()
            .iter()
            .map(|w| {
                let clip = self.clip(w.wavebank, w.index)?;
                Ok(ResolvedWave { wavebank: w.wavebank, index: w.index, weight: w.weight, clip_hash: clip.clip_hash })
            })
            .collect::<Result<_, _>>()?;
        let positional = group.head.unknown_14 & 0xFF != 0;
        let wave3d = Wave3d {
            min_distance: group.head.min_distance,
            max_distance: group.head.max_distance,
            exponent: group.head.distance_exponent,
            doppler_scale: group.head.doppler_scale,
        };
        let priority = group.head.unknown_10;
        Ok(ResolvedChoice { weight, soundbank, group_index, selection, waves, instance, loop_byte, positional, wave3d, priority })
    }

    /// The resident clip at `(wavebank, index)`.
    pub fn clip(&self, wavebank: u32, index: u32) -> Result<&DecodedClip, ResolveError> {
        let bank = self.find_wavebank(wavebank).ok_or(ResolveError::WavebankNotResident(wavebank))?;
        bank.clips.get(index as usize).ok_or(ResolveError::WaveIndexOutOfRange {
            wavebank,
            index,
            waves: bank.clips.len(),
        })
    }

    // ---- the engine's bank lists (soundbanks +0x30, wavebanks +0x40) ---------------------------------

    /// `0x0082F960`: the resident soundbank whose body holds `hash` at `+0x04` (the exe walks the list
    /// at `+0x30` of the bank-list object in insertion order and answers the first match).
    pub fn find_soundbank(&self, hash: u32) -> Option<&Soundbank> {
        self.soundbanks.get(&hash)
    }

    /// `0x0082E820`: the cue `index` of the resident soundbank `bank` (the exe reads the cue count at `+0x0A`
    /// of the body and answers `body + [+0x18] + [[+0x1C] + 4 * index]`).
    pub fn soundbank_cue(&self, bank: u32, index: u16) -> Option<&Cue> {
        self.find_soundbank(bank)?.cues.get(index as usize)
    }

    /// `0x0082E870`: the resident wavebank whose body holds `hash` at `+0x04` (the list at `+0x40`).
    pub fn find_wavebank(&self, hash: u32) -> Option<&Wavebank> {
        self.wavebanks.get(&hash)
    }

    /// `0x0082E8B0`: whether the resident wavebank `hash` is a streamed one (the byte at `+0x0A` of its body
    /// is not 0); false when it is not resident.
    pub fn wavebank_streamed(&self, hash: u32) -> bool {
        self.find_wavebank(hash).is_some_and(|b| b.stream_name.is_some())
    }

    /// `0x0082E790`: the clip record `index` of the resident wavebank `hash` (the exe answers
    /// `body + [+0x10] + stride * index` with no count check).
    pub fn wavebank_clip(&self, hash: u32, index: u16) -> Option<&DecodedClip> {
        self.find_wavebank(hash)?.clips.get(index as usize)
    }

    /// `0x0082F420`: a wavebank joins the end of the engine's wavebank list; the exe answers the bank hash
    /// the body repeats at `+0x0C`.
    pub fn register_wavebank(&mut self, bank: Wavebank) -> u32 {
        let hash = bank.self_hash;
        self.wavebanks.insert(hash, bank);
        hash
    }

    /// `0x0082F640`: the wavebank leaves the list; false when no resident wavebank has `hash`. The exe then
    /// releases the sound instances that play from the bank (`0x0082F8A0`), which this engine does not do.
    pub fn unload_wavebank(&mut self, hash: u32) -> bool {
        let found = self.wavebanks.remove(&hash).is_some();
        if found {
            println!("[unported] 0x0082F8A0");
        }
        found
    }

    /// `0x0082F6C0`: the soundbank leaves the list; false when no resident soundbank has `hash`. The exe first
    /// stops the sound instances of the bank that are playing (`0x00835720`) and releases the rest
    /// (`0x0082F7E0`), which this engine does not do.
    pub fn unload_soundbank(&mut self, hash: u32) -> bool {
        let found = self.soundbanks.remove(&hash).is_some();
        if found {
            println!("[unported] 0x0082F7E0");
        }
        found
    }

    /// `0x0082F4B0`: the bytes a wavebank body takes resident, from the body's own header: `stride * count`
    /// (stride `0x24`, or `0x64` when the byte at `+0x01` is 1) from the record offset at `+0x10`, plus
    /// every record's word at `+0x18` (a streamed bank's records are walked with stride `0x64` for any
    /// non-zero byte at `+0x01`); an embedded bank (byte `+0x0A` is 0) rounds up to the multiple
    /// `alignment()` answers (the exe asks the sound device object `0x019C6170`, vtable `+0x40`, once, and
    /// only for an embedded bank). `None` when the version byte at `+0x00` is not `0x1D`, or the body ends
    /// before a field the exe reads.
    pub fn wavebank_resident_size(body: &[u8], alignment: impl FnOnce() -> u32) -> Option<u32> {
        use crate::le::{u16_at, u32_at, u8_at};
        if u8_at(body, 0)? != 0x1D {
            return None;
        }
        let form = u8_at(body, 1)?;
        let total_stride: u32 = if form == 1 { 0x64 } else { 0x24 };
        let walk_stride: u32 = if form != 0 { 0x64 } else { 0x24 };
        let streamed = u8_at(body, 0x0A)? != 0;
        let count = u32::from(u16_at(body, 0x08)?);
        let records = u32_at(body, 0x10)?;
        let mut sum = 0u32;
        if streamed {
            for i in 0..count {
                let record = records.wrapping_add(i.wrapping_mul(walk_stride)) as usize;
                sum = sum.wrapping_add(u32_at(body, record.checked_add(0x18)?)?);
            }
        }
        let total = total_stride.wrapping_mul(count).wrapping_add(records).wrapping_add(sum);
        if streamed {
            return Some(total);
        }
        let align = alignment().wrapping_sub(1);
        Some(total.wrapping_add(align) & !align)
    }

    /// Install the parsed sound database (chain: `Sound.AddPgAsset("Mercs2Globals","sounddb")`).
    pub fn set_sounddb(&mut self, db: SoundDb) {
        // FUN_00835b80: every parameter the global catalog declares gets an entry, 0.0 until set
        // (the entry constructor at 0x008335A0); an undeclared one reads −1.0 (FUN_0082f170).
        for p in &db.params {
            self.global_params.entry(*p).or_insert(0.0);
        }
        self.sounddb = db;
    }

    /// Attach a device sink (e.g. `CpalSink::try_default()`), replacing the headless default. The
    /// mixer is unaffected — it always renders; the sink only decides where the frames go.
    pub fn set_sink(&mut self, sink: Box<dyn AudioSink>) {
        self.sink = sink;
    }

    // ---- listeners -------------------------------------------------------------------------------

    /// `UpdateListeners` (`FUN_00608aa0`): set listener `slot`'s pose/velocity.
    pub fn set_listener(&mut self, slot: usize, l: Listener) {
        self.listeners.set(slot, l);
    }

    /// Once a frame, the listener from the camera: UpdateListeners (`FUN_00608AA0`) refreshes its
    /// record from the camera owner's world matrix (`camera`, D3D row-major) — the quaternion of its
    /// rotation (`FUN_008231D0`, `0x00608AFE`) and its translation (`0x00608AD9`..`0x00608ADD`) — unless
    /// the position is locked (`0x00608ACE`) or there is no camera (`0x00608ACC`); either way the record
    /// is appended (`0x00608B18`) and `FUN_00606560` sets listener slot 0 from it
    /// ([`Listener::from_record`]). A locked listener so keeps its pose, and its velocity is zero.
    pub fn update_listener(&mut self, camera: Option<&[f32; 16]>, dt: f32) {
        if let (Some(m), false) = (camera, self.listener_locked) {
            self.listener_record = Some((Vec3::new(m[12], m[13], m[14]), mercs2_core::d3dx::matrix_to_quaternion(m)));
        }
        if let Some((position, rotation)) = self.listener_record {
            let slot0 = self.listeners.mix_listener().position;
            self.listeners.set(0, Listener::from_record(position, rotation, slot0, dt));
        }
    }

    /// `Sound.LockListenerPosition(bLock)` (`FUN_005E1430`): the byte UpdateListeners tests.
    pub fn lock_listener_position(&mut self, lock: bool) {
        self.listener_locked = lock;
    }

    // ---- Sound.* : playback ----------------------------------------------------------------------

    /// Start a cue, 2D or at a fixed position: the Pal cue start (`FUN_0082E960` → `FUN_00834AD0`,
    /// then `FUN_008354E0`). `Sound.CueSound(emitter, cue)` reaches it through the object's emitter
    /// record ([`cue_sound_on_object`]).
    ///
    /// Resolve the cue through every path, refuse what cannot be played ([`CueError`]), and start a
    /// playback ([`crate::playback`]) whose sounds fire, pick their waves and follow their automation
    /// on each [`tick`](Self::tick). If `position` is given, the cue gets its own emitter there, at
    /// rest, and its positional instances mix through the emitter's source (speaker gains, distance
    /// volume and Doppler against listener 0, [`crate::spatial`]); [`update_emitter`] moves it.
    /// Cue-local curve parameters are given by [`cue_sound_with_params`].
    ///
    /// [`cue_sound_on_object`]: Self::cue_sound_on_object
    /// [`update_emitter`]: Self::update_emitter
    /// [`cue_sound_with_params`]: Self::cue_sound_with_params
    pub fn cue_sound(&mut self, cue_id: u32, position: Option<Vec3>) -> Result<CueHandle, CueError> {
        self.cue_sound_with_params(cue_id, position, &[])
    }

    /// The cue-local curve parameters of `cue_id`'s multi-track body: the ones a start gives values for, 0.0 until it does. Empty for a
    /// cue with none, an unknown cue or one whose bank is not resident.
    pub fn cue_param_hashes(&self, cue_id: u32) -> Vec<u32> {
        let Some(entry) = self.sounddb.find_cue(cue_id) else { return Vec::new() };
        match self.resolve_cue(entry) {
            Ok(r) => r.multitrack.map(|m| m.params).unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }

    /// [`cue_sound`](Self::cue_sound) with values for the cue's own curve parameters.
    pub fn cue_sound_with_params(
        &mut self,
        cue_id: u32,
        position: Option<Vec3>,
        params: &[(u32, f32)],
    ) -> Result<CueHandle, CueError> {
        let params: HashMap<u32, f32> = params.iter().copied().collect();
        match self.playable_cue(cue_id, &params) {
            Ok((cue, resolved)) => match self.start_playback(&cue, resolved, position, params, None, None) {
                Some(handle) => Ok(handle),
                None => Err(self.refused(cue_id, CueError::Outranked)),
            },
            Err(e) => Err(self.refused(cue_id, e)),
        }
    }

    /// The entry and the resolved chain of a cue that can be played with `params`.
    fn playable_cue(&self, cue_id: u32, params: &HashMap<u32, f32>) -> Result<(CueEntry, ResolvedCue), CueError> {
        let cue: CueEntry = *self.sounddb.find_cue(cue_id).ok_or(CueError::Unknown(cue_id))?;
        let resolved = self.resolve_cue(&cue).map_err(CueError::Resolve)?;
        self.check_playable(&resolved, params, &mut HashSet::from([cue_id]))?;
        Ok((cue, resolved))
    }

    /// Record a refused start ([`note_unplayed`](Self::note_unplayed)) and hand its error back.
    fn refused(&mut self, cue_id: u32, e: CueError) -> CueError {
        self.unplayed.note(cue_id, &e);
        e
    }

    // ---- what did not play -----------------------------------------------------------------------

    /// Record a sound that was asked for and will not play, with why: for a system whose sounds do not
    /// reach this engine yet. The starts the engine refuses itself are recorded where they fail.
    pub fn note_unplayed(&mut self, cue: u32, reason: impl std::fmt::Display) {
        self.unplayed.note(cue, reason);
    }

    /// The hash of a cue name, remembering the name for the not-played lines.
    pub fn cue_hash(&mut self, name: &str) -> u32 {
        self.unplayed.name(name)
    }

    /// Every sound asked for that did not play, with its reason and how often.
    pub fn unplayed(&self) -> Vec<Unplayed> {
        self.unplayed.entries()
    }

    /// `Sound.CueSound(emitter, cue)`: start a cue on an object's emitter.
    ///
    /// The shim (`FUN_005E0FF0`) posts `{0, object, 4, 0, …, cue hash, 0}` to the game message queue
    /// (`0x00446340`, whose SecuROM splice emulates to `cmp byte [0x0122DDA0], 0` and the queue body
    /// at `0x00446347`); `PgSound`'s `CollisionHandling` (`FUN_005FD5F0`) drains it into
    /// `FUN_005FD760`, whose case 0 queues a cue command (`FUN_00607510`, mode 0) holding the
    /// object's position (`FUN_00665AF0`; the vector is zeroed first, `0x00607530`..`0x0060756F`, and
    /// stays zero when the object has none). `PgSoundPlayer::Update` runs it (`FUN_00607610` case 0 →
    /// `FUN_006033C0`): find or create the object's emitter record (`FUN_006035F0` → `0x0047ADC0`;
    /// a new record for a non-zero object gets a holder at that position, at rest, `FUN_00603B30`),
    /// then `FUN_00603C10` → `FUN_00603EF0` → `0x00593BA0`: find the cue and start it
    /// (`FUN_0082E960`) with the emitter `record.object ? record +0x14 : 0`, and add it to the
    /// record's cues. The records are the ones [`update_object_emitters`] moves.
    ///
    /// `object` 0 plays 2D (its record gets no holder). `object_position` is the object's position
    /// now, `None` when it has none. A record is made before the cue is looked up, so a refused cue
    /// still leaves one, which the next [`update_object_emitters`] updates once and drops, as the
    /// engine does.
    ///
    /// [`update_object_emitters`]: Self::update_object_emitters
    pub fn cue_sound_on_object(
        &mut self,
        object: u64,
        object_position: Option<Vec3>,
        cue_id: u32,
    ) -> Result<CueHandle, CueError> {
        self.cue_sound_on_object_with(object, object_position, cue_id, None)
    }

    /// [`cue_sound_on_object`](Self::cue_sound_on_object) with one parameter's value, which `FUN_00603C10` gives the cue
    /// before it starts (`0x00603C89`, as [`set_object_params`](Self::set_object_params) does each frame: clamped to
    /// `[0, 1]`, ignored by a cue without it).
    pub fn cue_sound_on_object_with(
        &mut self,
        object: u64,
        object_position: Option<Vec3>,
        cue_id: u32,
        param: Option<(u32, f32)>,
    ) -> Result<CueHandle, CueError> {
        let params: HashMap<u32, f32> = param.into_iter().map(|(hash, value)| (hash, value.clamp(0.0, 1.0))).collect();
        if object == 0 {
            return self.cue_sound(cue_id, None);
        }
        let record = match self.objects.iter().position(|o| o.object == object) {
            Some(i) => i,
            None => {
                let emitter = self.new_handle().0;
                self.holders.insert(emitter, Holder::at(object_position.unwrap_or(Vec3::ZERO)));
                self.objects.push(ObjectEmitter { object, emitter, cues: Vec::new() });
                self.objects.len() - 1
            }
        };
        let emitter = self.objects[record].emitter;
        let (cue, resolved) = match self.playable_cue(cue_id, &params) {
            Ok(playable) => playable,
            Err(e) => return Err(self.refused(cue_id, e)),
        };
        let position = self.holders[&emitter].position;
        // With no cue instance free `0x00593BA0` links nothing to the record (`0x00593C2C`).
        let Some(handle) = self.start_playback(&cue, resolved, Some(position), params, None, Some(emitter)) else {
            return Err(self.refused(cue_id, CueError::Outranked));
        };
        self.objects[record].cues.push(ObjectCue { cue: cue_id, handle, held: false });
        Ok(handle)
    }

    /// `FUN_006034B0` → `FUN_006036C0` for every object emitter record, in creation order: drop the
    /// record's finished cues; if the object has a position (`position_of`), move its emitter there
    /// ([`update_emitter`](Self::update_emitter), four draws from `rng`, the game's global random
    /// state); then free a record left with no cues. Call it once a frame, after the frame's cues
    /// are started and before [`tick`](Self::tick) (`PgSoundPlayer::Update` runs it after the cue
    /// commands, `FUN_00607610`, and before the Pal update, `FUN_0082EE60`).
    ///
    /// An object with no position (`position_of` gives `None`) is one no longer in the sound object
    /// table (`DAT_01175FAC`): its emitter stays where it is, and — the record still holding cues —
    /// `FUN_006036C0` calls `FUN_00603D20(0, 0, 1)` (`0x00603B18`), which stops the cues that loop
    /// for ever ([`stop_record_cues`](Self::stop_record_cues)). A finite cue plays
    /// on to its end, and the record stays until its last cue has finished.
    pub fn update_object_emitters(&mut self, dt: f32, rng: &mut Lcg, mut position_of: impl FnMut(u64) -> Option<Vec3>) {
        let mut i = 0;
        while i < self.objects.len() {
            let mut cues = std::mem::take(&mut self.objects[i].cues);
            let (mut reported, mut listed) = (std::mem::take(&mut self.reported), std::mem::take(&mut self.cue_reports));
            drop_ended_cues(self.objects[i].object as u32, &mut cues, &mut reported, |h| self.cue_is_playing(h), &mut listed);
            (self.reported, self.cue_reports) = (reported, listed);
            self.objects[i].cues = cues;
            let (object, emitter) = (self.objects[i].object, self.objects[i].emitter);
            match position_of(object) {
                Some(p) => self.update_emitter(EmitterId(emitter), p, dt, rng),
                None => self.stop_record_cues(i, 0, true),
            }
            if self.objects[i].cues.is_empty() {
                self.holders.remove(&emitter);
                self.objects.remove(i);
            } else {
                i += 1;
            }
        }
        // The cues started on no object have no record here; the exe links them to the record of object 0.
        let mut reported = std::mem::take(&mut self.reported);
        reported.retain(|r| {
            let keep = r.key != 0 || self.cue_is_playing(r.handle);
            if !keep {
                self.cue_reports.push(CueReport::of_end(0, r.cue, r.category, r.handle.0));
            }
            keep
        });
        self.reported = reported;
    }

    /// `0x005FD760` on one command of the sound system's command queue, with the sound player's case for what it asks
    /// (`0x00607610`) done at once. `position` is the object's position now (`0x00665AF0`), `None` when it has none.
    /// A start that wants a report lists [`CueReport::of_start`], and its end is listed by the
    /// [`Self::update_object_emitters`] that drops it; [`Self::post_cue_reports`] posts the list.
    ///
    /// Left out, each with a line: the count of category 6 starts (`0x005FFF60`) and the player's case 2
    /// (`0x00603480`).
    pub fn perform_command(&mut self, command: &EngineEvent, gate: &CommandGate, position: Option<Vec3>) -> Result<(), String> {
        let Some(request) = command_request(command, gate)? else { return Ok(()) };
        let object = u64::from(request.key);
        match player_case(request.op) {
            Some(PlayerCase::Start) => {
                if request.category == 6 {
                    println!("[unported] 0x005FFF60 a commanded category 6 start is not counted");
                }
                // A refused start is in the not-played log.
                let started = self.cue_sound_on_object_with(object, position, request.cue, Some((request.param, request.value))).ok();
                if request.flag != 0 {
                    let handle = started.map(|h| h.0);
                    self.cue_reports.push(CueReport::of_start(request.key, request.cue, request.category, handle));
                    if let Some(handle) = started {
                        self.reported.push(ReportedCue { handle, key: request.key, cue: request.cue, category: request.category });
                    }
                }
            }
            Some(PlayerCase::Stop) => self.stop_object_cue(object, request.cue),
            Some(PlayerCase::StopEndless) => self.stop_object_endless(object),
            Some(PlayerCase::HoldResume) => self.toggle_object_cues_held(object, request.cue),
            Some(PlayerCase::Case603480) => println!("[unported] 0x00603480 the sound player's case 2 is not run"),
            None => {}
        }
        Ok(())
    }

    /// `0x005FD5F0`'s command queue half: [`Self::perform_command`] on every command waiting for `reader`
    /// ([`take_commands`]). `position_of` gives an object's position.
    pub fn perform_sound_commands(
        &mut self,
        queues: &mut dyn SoundQueues,
        reader: u32,
        gate: &CommandGate,
        mut position_of: impl FnMut(u32) -> Option<Vec3>,
    ) -> Result<(), String> {
        let mut failed = Ok(());
        take_commands(queues, reader, |command| {
            let done = self.perform_command(&command, gate, position_of(command.key));
            if failed.is_ok() {
                failed = done;
            }
        })?;
        failed
    }

    /// `0x00607B90`: post the sound player's listed cue reports ([`post_reports`]).
    pub fn post_cue_reports(&mut self, queues: &mut dyn SoundQueues) {
        post_reports(&mut self.cue_reports, queues);
    }

    /// The parameters of an object's sound table entry (`[0x01175FAC]`, 16 at most), which `FUN_006036C0` writes to every
    /// cue on its record each frame through `FUN_0082F1A0`: each value clamped to `[0, 1]`, then given to the cue's child
    /// cue and to the cue's own parameter of that hash (`FUN_008357F0`); a cue without it ignores it. Call it before
    /// [`update_object_emitters`](Self::update_object_emitters), which is the rest of that function.
    ///
    /// A value past the last point of a curve makes retail read the word behind the curve (`0x0083F81B`). That write is
    /// skipped here, so the cue keeps its last value, and it goes to the not-played log.
    pub fn set_object_params(&mut self, object: u64, params: &[(u32, f32)]) {
        let Some(record) = self.objects.iter().find(|o| o.object == object) else { return };
        let mut cues = record.cues.clone();
        while let Some(ObjectCue { cue, handle, .. }) = cues.pop() {
            let Some(pb) = self.playbacks.iter_mut().find(|p| p.handle == handle) else { continue };
            cues.extend(pb.child.map(|handle| ObjectCue { cue, handle, held: false }));
            let Some(m) = &pb.resolved.multitrack else { continue };
            let mut refused = Vec::new();
            for &(param, value) in params.iter().filter(|(p, _)| m.params.contains(p)) {
                let value = value.clamp(0.0, 1.0);
                match check_curves(m, param, value) {
                    Ok(()) => {
                        pb.params.insert(param, value);
                    }
                    Err(e) => refused.push(e),
                }
            }
            for e in refused {
                self.unplayed.note(cue, format_args!("a parameter keeps its last value (0x0083F81B): {e}"));
            }
        }
    }

    /// The value the parameter `hash` has on the first of `object`'s cues whose curves read it; `None` when none does.
    pub fn object_param(&self, object: u64, hash: u32) -> Option<f32> {
        let record = self.objects.iter().find(|o| o.object == object)?;
        let reads = |p: &&Playback| p.resolved.multitrack.as_ref().is_some_and(|m| m.params.contains(&hash));
        let cue = record.cues.iter().filter_map(|c| self.playbacks.iter().find(|p| p.handle == c.handle)).find(reads)?;
        Some(cue.params.get(&hash).copied().unwrap_or(0.0))
    }

    /// The cue hashes playing on `object`'s record, in start order, without those fading out after a stop.
    pub fn object_cues(&self, object: u64) -> Vec<u32> {
        let cues = self.objects.iter().filter(|o| o.object == object).flat_map(|o| &o.cues);
        let playing = |h: CueHandle| self.playbacks.iter().any(|p| p.handle == h && p.state == RunState::Playing);
        cues.filter(|c| playing(c.handle)).map(|c| c.cue).collect()
    }

    /// `FUN_00607610` case 1: `FUN_00603D20(hash, 0, 0)` on `object`'s record, which stops its first
    /// playing cue of that hash. An object with no record has nothing to stop.
    pub fn stop_object_cue(&mut self, object: u64, hash: u32) {
        if let Some(record) = self.objects.iter().position(|o| o.object == object) {
            self.stop_record_cues(record, hash, false);
        }
    }

    /// `FUN_00607610` case 3: `FUN_00603D20(0, 0, 1)` on `object`'s record, which stops its cues that loop for ever.
    pub fn stop_object_endless(&mut self, object: u64) {
        if let Some(record) = self.objects.iter().position(|o| o.object == object) {
            self.stop_record_cues(record, 0, true);
        }
    }

    /// `FUN_00603D20(hash, 0, forever)` on object record `record`; `(0, 0, 1)` is the call for an object
    /// that has left the sound object table. The body after its SecuROM splice (`0x00603D3B`, which loads
    /// the Pal engine `[0x011763FC]` into `ebp`, returning to `0x00603D41`) walks the record's cue links in
    /// order; for each, with `all` = 0:
    ///
    /// 1. `forever` set: the link's cue instance is found in the Pal cue list (`[ebp+0x50]`, instance
    ///    `+0x14C` = link `+0x08`) and `FUN_00835910` says whether it loops for ever (`0x00603DC3`);
    /// 2. the link matches when its cue hash (link `+0x00`) equals `hash` (`0x00603D88`);
    /// 3. if either holds (or `all`), and the cue's state (`+0x164`) is 0 or 1 (`0x00603DD0`), the
    ///    link's `+0x05` byte (set to 1 by `FUN_00603C10`; the record here does not carry it) is
    ///    cleared and the cue stops (`FUN_00835720(0)`, `0x00603E06`, which is
    ///    [`release`](Self::release)); a matching link then ends the walk (`0x00603E11`).
    ///
    /// The links stay in the record: a stopped cue is dropped at the update that finds it done.
    fn stop_record_cues(&mut self, record: usize, hash: u32, forever: bool) {
        for k in 0..self.objects[record].cues.len() {
            let link = self.objects[record].cues[k];
            let Some(i) = self.playbacks.iter().position(|p| p.handle == link.handle) else { continue };
            let endless = forever && loops_forever(&self.playbacks[i]);
            let matches = link.cue == hash;
            if !(endless || matches) || self.playbacks[i].state != RunState::Playing {
                continue;
            }
            let mut pb = self.take_playback(i);
            self.release(&mut pb);
            self.playbacks[i] = pb;
            if matches {
                break;
            }
        }
    }

    /// Move an emitter with its object ([`Holder::update`], `FUN_006036C0`): its position becomes
    /// `object_position` plus the jitter drawn from `rng`, its velocity the finite difference over
    /// `dt` (zero when `dt` is 0), and its source takes both. Panics on an emitter that does not
    /// exist.
    pub fn update_emitter(&mut self, emitter: EmitterId, object_position: Vec3, dt: f32, rng: &mut Lcg) {
        let h = self
            .holders
            .get_mut(&emitter.0)
            .unwrap_or_else(|| panic!("update_emitter: emitter {} does not exist", emitter.0));
        h.update(object_position, dt, rng);
        let h = *h;
        if self.mixer.has_emitter(emitter.0) {
            self.mixer.set_emitter(emitter.0, h.position, h.velocity);
        }
    }

    /// The emitter a started cue plays through, when it is positional.
    pub fn cue_emitter(&self, handle: CueHandle) -> Option<EmitterId> {
        let pb = self.playbacks.iter().find(|p| p.handle == handle)?;
        self.holders.contains_key(&pb.emitter).then_some(EmitterId(pb.emitter))
    }

    /// An emitter's holder (its position and velocity).
    pub fn emitter(&self, emitter: EmitterId) -> Option<Holder> {
        self.holders.get(&emitter.0).copied()
    }

    /// The emitter of an object's record, while it has one.
    pub fn object_emitter(&self, object: u64) -> Option<EmitterId> {
        self.objects.iter().find(|o| o.object == object).map(|o| EmitterId(o.emitter))
    }

    /// Allocate and play a resolved, playable cue (`FUN_00834ad0` then `FUN_008354e0`). A multi-track
    /// cue draws once and, if its `+0x18` value is below the draw, is done at once. `emitter` is the
    /// emitter it plays through — its parent's for a child, its object's for a cue on an object —
    /// and `None` gives a positional cue its own at `position`. `None` with every cue instance in use
    /// ([`CUE_CAPACITY`](Self::CUE_CAPACITY)): the cue start `0x0082E960` has counted its handle and then finds
    /// its ring empty (`0x0082E977`, `0x0082E987`).
    fn start_playback(
        &mut self,
        cue: &CueEntry,
        resolved: ResolvedCue,
        position: Option<Vec3>,
        params: HashMap<u32, f32>,
        parent: Option<(CueHandle, Option<usize>)>,
        emitter: Option<u32>,
    ) -> Option<CueHandle> {
        let req = self.voice_template(cue, position);
        let handle = self.new_handle();
        if self.playbacks.len() >= Self::CUE_CAPACITY {
            return None;
        }
        let emitter = match emitter {
            Some(e) => e,
            None => {
                if let Some(p) = position {
                    self.holders.insert(handle.0, Holder::at(p));
                }
                handle.0
            }
        };
        let (tracks, loop_count) = match &resolved.multitrack {
            Some(m) => (m.tracks.iter().map(|t| TrackPlayback::new(t.byte_00)).collect(), m.byte_10),
            None => (Vec::new(), 0),
        };
        let mut pb = Playback {
            handle,
            resolved,
            req,
            position,
            params,
            direct: None,
            state: RunState::Playing,
            single_state: 0,
            single: None,
            loop_count,
            cue_time: 0.0,
            cue_automation: AutomationState::default(),
            cue_last: AutomationOutput::default(),
            tracks,
            child: None,
            parent,
            emitter,
            control: CueControl::default(),
        };
        if let Some(m) = &pb.resolved.multitrack {
            let r = self.rng.next_unit();
            if m.unknown_18 < r {
                pb.state = RunState::Done;
            }
        }
        self.playbacks.push(pb);
        Some(handle)
    }

    /// Start a kind-7 child cue (`FUN_0082e930`). The engine's start fails when the cue is not in the
    /// sound database or its soundbank is not loaded (`FUN_00834ad0` returns 0), which the parent treats
    /// as a finished child; with no cue instance free the parent waits one update ([`ChildStart`]). The child plays at its parent's position, through its
    /// parent's emitter (`emitter`, the parent's [`Playback::emitter`]).
    ///
    /// `FUN_0082e930` calls the Pal cue start `FUN_0082e960` (Ghidra's `thunk_FUN_024b9220`: its first
    /// instruction is a SecuROM splice, which emulating the runtime dump shows to be
    /// `mov ecx, [0x01176400]`; the rest is plain `.text`) with the parent's emitter (`+0x118` /
    /// `+0xC8`, which is the parent's own start argument 3) and `0, 0` for the instance flags `+0x82` /
    /// `+0x83`. The allocation and play it does are the ones [`cue_sound`](Self::cue_sound) models.
    fn start_child(
        &mut self,
        guid: u32,
        position: Option<Vec3>,
        parent: (CueHandle, Option<usize>),
        emitter: u32,
    ) -> ChildStart {
        let Some(cue) = self.sounddb.find_cue(guid).copied() else {
            self.unplayed.note(guid, format!("child cue: {}", CueError::Unknown(guid)));
            return ChildStart::Failed;
        };
        let resolved = match self.resolve_cue(&cue) {
            Ok(r) => r,
            Err(e @ ResolveError::SoundbankNotResident(_)) => {
                self.unplayed.note(guid, format!("child cue: {e}"));
                return ChildStart::Failed;
            }
            Err(e) => panic!("child cue 0x{guid:08X} was checked playable when its parent started: {e}"),
        };
        match self.start_playback(&cue, resolved, position, HashMap::new(), Some(parent), Some(emitter)) {
            Some(handle) => ChildStart::Started(handle),
            None => {
                self.unplayed.note(guid, format!("child cue: {}", CueError::Outranked));
                ChildStart::NoInstance
            }
        }
    }

    /// Play an explicit sample source for a cue (tests, synthesized audio): one voice, no automation. It is no cue
    /// start of the exe: only the voice pool bounds it, not [`CUE_CAPACITY`](Self::CUE_CAPACITY).
    pub fn cue_sound_with_source(
        &mut self,
        cue_id: u32,
        position: Option<Vec3>,
        source: Box<dyn SampleSource>,
    ) -> Result<CueHandle, CueError> {
        let cue: CueEntry = *self.sounddb.find_cue(cue_id).ok_or(CueError::Unknown(cue_id))?;
        let req = self.voice_template(&cue, position);
        let id = self.pool.acquire(&req).ok_or(CueError::Outranked)?;
        self.mixer.attach(id, source);
        let handle = self.new_handle();
        if let Some(pos) = position {
            // A positional cue's voices are mixed through its emitter's source. An explicit source
            // has no group, so no 3D parameters: speaker gains apply, no distance volume or Doppler.
            self.holders.insert(handle.0, Holder::at(pos));
            self.mixer.set_emitter(handle.0, pos, Vec3::ZERO);
            self.mixer.set_source(id, SourceKey::Emitter(handle.0));
        }
        self.playbacks.push(Playback {
            handle,
            resolved: ResolvedCue { soundbank: 0, cue_index: 0, gain: 1.0, multitrack: None, sounds: Vec::new() },
            req,
            position,
            params: HashMap::new(),
            direct: Some(id),
            state: RunState::Playing,
            single_state: 0,
            single: None,
            loop_count: 0,
            cue_time: 0.0,
            cue_automation: AutomationState::default(),
            cue_last: AutomationOutput::default(),
            tracks: Vec::new(),
            child: None,
            parent: None,
            emitter: handle.0,
            control: CueControl::default(),
        });
        Ok(handle)
    }

    /// `Sound.CueSound` by cue *name* (hashes then [`cue_sound`](Self::cue_sound)).
    pub fn cue_sound_by_name(&mut self, name: &str, position: Option<Vec3>) -> Result<CueHandle, CueError> {
        self.cue_sound(pandemic_hash_m2(name), position)
    }

    /// The live sound instances a started cue holds, with their current base values.
    pub fn cue_instances(&self, handle: CueHandle) -> Vec<Instance> {
        let Some(pb) = self.playbacks.iter().find(|p| p.handle == handle) else { return Vec::new() };
        pb.single.into_iter().chain(pb.tracks.iter().flat_map(|t| t.sounds.instances.iter().copied())).collect()
    }

    /// The voices a started cue currently owns.
    pub fn cue_voices(&self, handle: CueHandle) -> Vec<VoiceId> {
        let Some(pb) = self.playbacks.iter().find(|p| p.handle == handle) else { return Vec::new() };
        pb.direct
            .into_iter()
            .chain(pb.single.and_then(|i| i.voice))
            .chain(pb.tracks.iter().flat_map(|t| t.sounds.instances.iter().filter_map(|i| i.voice)))
            .collect()
    }

    /// Whether a started cue is still playing (it has not reached its done state). The lookup of a started
    /// cue by its handle is `0x0082F3F0` (the exe walks the list at `+0x50` for the instance whose id at
    /// `+0x14C` is the handle; a negative handle finds none): here and in every other method that takes a
    /// handle the port finds the cue in `playbacks` by `p.handle == handle`.
    pub fn cue_is_playing(&self, handle: CueHandle) -> bool {
        self.playbacks.iter().any(|p| p.handle == handle && p.state != RunState::Done)
    }

    /// The waves a started cue can reach (`wavebank`, record `index`, resident `clip_hash`), in track / sound / choice /
    /// wave order: the samples its play picks from. Empty for a handle that is not playing.
    pub fn cue_waves(&self, handle: CueHandle) -> Vec<(u32, u32, u32)> {
        let Some(pb) = self.playbacks.iter().find(|p| p.handle == handle) else { return Vec::new() };
        pb.resolved.waves().map(|w| (w.wavebank, w.index, w.clip_hash)).collect()
    }

    /// The child cues a started cue has running: its own (kind 7 in its event table) and its tracks'.
    pub fn cue_children(&self, handle: CueHandle) -> Vec<CueHandle> {
        let Some(pb) = self.playbacks.iter().find(|p| p.handle == handle) else { return Vec::new() };
        pb.child.into_iter().chain(pb.tracks.iter().filter_map(|t| t.child)).collect()
    }

    /// Set a global parameter (the Pal global table the curves fall back to). Refused when a playing
    /// cue has a curve over it that the value lies past.
    pub fn set_global_param(&mut self, param: u32, value: f32) -> Result<(), CueError> {
        let mut bodies = Vec::new();
        let mut visited = HashSet::new();
        for pb in &self.playbacks {
            if let Some(m) = &pb.resolved.multitrack {
                self.with_children(m, &mut visited, &mut bodies);
            }
        }
        for m in &bodies {
            if !m.params.contains(&param) {
                check_curves(m, param, value)?;
            }
        }
        self.global_params.insert(param, value);
        Ok(())
    }

    /// `m` and every multi-track body its kind-7 children can reach (children a playing cue may still
    /// start read the global parameters too).
    fn with_children(&self, m: &MultiTrackCue, visited: &mut HashSet<u32>, out: &mut Vec<MultiTrackCue>) {
        out.push(m.clone());
        for a in m.events.iter().chain(m.tracks.iter().flat_map(|t| t.automation.iter())) {
            let Automation::Kind7 { cue, .. } = a else { continue };
            if !visited.insert(*cue) {
                continue;
            }
            let Some(entry) = self.sounddb.find_cue(*cue) else { continue };
            if let Ok(ResolvedCue { multitrack: Some(child), .. }) = self.resolve_cue(entry) {
                self.with_children(&child, visited, out);
            }
        }
    }

    fn new_handle(&mut self) -> CueHandle {
        let h = CueHandle(self.next_handle);
        self.next_handle = self.next_handle.wrapping_add(1).max(1);
        h
    }

    /// The voice request a cue's voices share. Whether an instance is positional is its group's
    /// (`ResolvedChoice::positional`); a wave loops by its own count, not the voice's. No distance
    /// start delay: `FUN_008369e0` adds one only for a multi-wave group whose `+0x44` byte is set
    /// (`0x00836ABF`), and that byte is 0 in every retail group (the soundbank reader requires it).
    fn voice_template(&self, cue: &CueEntry, position: Option<Vec3>) -> VoiceRequest {
        VoiceRequest {
            cue_guid: cue.guid,
            priority: cue.priority,
            category: cue.category,
            gain: 1.0,
            looping: false,
            positional: position.is_some(),
            start_delay: 0.0,
        }
    }

    /// Refuse a cue this engine cannot play faithfully: a curve (kinds 5 and 6, or a kind-8 curve a
    /// kind-9 record reads) whose parameter is unset or lies past its last point, a kind-9 curve index
    /// past the curve table, a filter scan past the event table, and a child cue that is refused
    /// itself. `visited` holds the cues already checked on this chain (a child chain may lead back to
    /// its start).
    fn check_playable(
        &self,
        resolved: &ResolvedCue,
        params: &HashMap<u32, f32>,
        visited: &mut HashSet<u32>,
    ) -> Result<(), CueError> {
        let Some(m) = &resolved.multitrack else { return Ok(()) };
        if m.curves.len() > m.events.len() {
            return Err(CueError::FilterScan { events: m.events.len(), curves: m.curves.len() });
        }
        for a in m.events.iter().chain(m.tracks.iter().flat_map(|t| t.automation.iter())) {
            match a {
                Automation::Kind9 { curve_a, curve_b, .. } => {
                    for index in [*curve_a, *curve_b].into_iter().filter(|&i| i != u32::MAX) {
                        let i = (index & 0xFF) as usize;
                        let Some(Automation::Curve { param, .. }) = m.curves.get(i) else {
                            return Err(CueError::Automation(AutomationError::CurveIndex {
                                index: index & 0xFF,
                                curves: m.curves.len(),
                            }));
                        };
                        let value = param_value(m, params, &self.global_params, *param);
                        check_curves(m, *param, value)?;
                    }
                }
                Automation::Curve { kind: crate::multitrack::CurveKind::Cue, .. } => {}
                Automation::Curve { param, .. } => {
                    let value = param_value(m, params, &self.global_params, *param);
                    check_curves(m, *param, value)?;
                }
                Automation::Kind7 { cue, .. } => self.check_child(*cue, visited)?,
                _ => {}
            }
        }
        Ok(())
    }

    /// A kind-7 child is playable when the engine's start would fail (not in the sound database, or
    /// its soundbank not loaded — the parent then treats it as finished) or when it is playable
    /// itself, with no cue-local parameter values (nothing supplies them to a child).
    fn check_child(&self, guid: u32, visited: &mut HashSet<u32>) -> Result<(), CueError> {
        if !visited.insert(guid) {
            return Ok(());
        }
        let Some(cue) = self.sounddb.find_cue(guid) else { return Ok(()) };
        let refused = |error: CueError| CueError::Child { cue: guid, error: Box::new(error) };
        match self.resolve_cue(cue) {
            Err(ResolveError::SoundbankNotResident(_)) => Ok(()),
            Err(e) => Err(refused(CueError::Resolve(e))),
            Ok(r) => self.check_playable(&r, &HashMap::new(), visited).map_err(refused),
        }
    }


    /// `Sound.StopSound(cue)` — release a started cue the way the cue stop `FUN_00835720` does: its
    /// voices fade out, its tracks stop looping, nothing more fires, and every track (and the cue)
    /// whose child cue is not running starts it, or stops the one that is. The cue is done once its
    /// instances and children have finished.
    pub fn stop_sound(&mut self, handle: CueHandle) {
        let Some(i) = self.playbacks.iter().position(|p| p.handle == handle) else { return };
        let mut pb = self.take_playback(i);
        self.release(&mut pb);
        self.playbacks[i] = pb;
    }

    /// `FUN_00835720`.
    fn release(&mut self, pb: &mut Playback) {
        if matches!(pb.state, RunState::Done | RunState::WaitingChild) {
            return;
        }
        // A stop takes a cue never released out of that state (`+0x164` = 3); a pause stays.
        pb.control.unreleased = false;
        if let Some(id) = pb.direct {
            self.pool.stop(id, true);
            pb.state = RunState::WaitingChild;
            return;
        }
        let position = pb.position;
        for t in 0..pb.tracks.len() {
            // FUN_0083c470.
            let tr = &mut pb.tracks[t];
            tr.loop_count = 0;
            for inst in &tr.sounds.instances {
                if let Some(id) = inst.voice {
                    self.pool.stop(id, true);
                }
            }
            tr.sounds.state = ListState::Fired;
            match tr.child {
                None => {
                    if let Some(guid) = tr.automation.child_cue() {
                        let start = self.start_child(guid, position, (pb.handle, Some(t)), pb.emitter);
                        pb.tracks[t].child = start.handle();
                        if self.finished_at_start(&start) {
                            // The engine's completion callback (LAB_0083c550) ran inside the start.
                            pb.tracks[t].state = RunState::Done;
                        }
                    }
                }
                Some(child) => self.release_handle(child),
            }
            let tr = &mut pb.tracks[t];
            if tr.state != RunState::Done {
                tr.state = RunState::WaitingChild;
            }
        }
        match pb.child {
            None => {
                if let Some(guid) = pb.cue_automation.child_cue() {
                    let start = self.start_child(guid, position, (pb.handle, None), pb.emitter);
                    pb.child = start.handle();
                    if self.finished_at_start(&start) {
                        // LAB_008359a0 ran inside the start: the cue finishes (its own state is set
                        // to 3 below regardless, as FUN_00835720 does).
                        self.finish(pb);
                    }
                }
            }
            Some(child) => self.release_handle(child),
        }
        if let Some(id) = pb.single.and_then(|i| i.voice) {
            self.pool.stop(id, true);
        }
        pb.single_state = 1;
        pb.state = RunState::WaitingChild;
    }

    fn release_handle(&mut self, handle: CueHandle) {
        if let Some(i) = self.playbacks.iter().position(|p| p.handle == handle) {
            let mut pb = self.take_playback(i);
            self.release(&mut pb);
            self.playbacks[i] = pb;
        }
    }

    /// `Sound.PauseSound(cue)` — pause a started cue and its voices (`+0x15E` bit 0, as `0x00835680` sets it).
    pub fn pause_sound(&mut self, handle: CueHandle) {
        for id in self.cue_voices(handle) {
            self.pool.pause(id);
        }
        if let Some(c) = self.control_mut(handle) {
            c.paused = true;
        }
    }

    /// `Sound.StopAndFlushAllSounds` — stop every voice and drop every started cue (no release: no
    /// child cue starts).
    pub fn stop_and_flush_all_sounds(&mut self) {
        let ids: Vec<VoiceId> = self.pool.iter_active().map(|v| v.id).collect();
        for id in ids {
            self.pool.stop(id, false);
        }
        self.playbacks.clear();
        // The cues' own emitters go with them; an object's stays with its record, which the next
        // `update_object_emitters` finds without cues and frees.
        let objects = &self.objects;
        self.holders.retain(|k, _| objects.iter().any(|o| o.emitter == *k));
    }

    // ---- Sound.* : categories --------------------------------------------------------------------

    /// `Sound.SetCategoryVolume(category, volume [, length])` (impl `FUN_00607960`).
    pub fn set_category_volume(&mut self, category: &str, volume: f32, length: f32) {
        self.categories
            .set_category_volume(category_id(category), volume, length);
    }
    /// `Sound.SetCategoryPitch(category, pitch [, length])`.
    pub fn set_category_pitch(&mut self, category: &str, pitch: f32, length: f32) {
        self.categories
            .set_category_pitch(category_id(category), pitch, length);
    }
    /// `Sound.GetCategoryVolume`.
    pub fn get_category_volume(&self, category: &str) -> f32 {
        self.categories.category_volume(category_id(category))
    }
    /// `Sound.GetCategoryPitch`.
    pub fn get_category_pitch(&self, category: &str) -> f32 {
        self.categories.category_pitch(category_id(category))
    }
    /// `Sound.FadeCategoryDown(category, level, length)`.
    pub fn fade_category_down(&mut self, category: &str, level: f32, length: f32) {
        self.categories
            .fade_category_down(category_id(category), level, length);
    }
    /// `Sound.FadeCategoryUp(category, level, length)`.
    pub fn fade_category_up(&mut self, category: &str, level: f32, length: f32) {
        self.categories
            .fade_category_up(category_id(category), level, length);
    }
    /// `Sound.SetMasterVolume(volume [, length])` (`FUN_0082f590` → StartMasterFade).
    pub fn set_master_volume(&mut self, volume: f32, length: f32) {
        self.categories.set_master_volume(volume, length);
    }
    /// `MrxSoundCategories.DuckMasterVolume(length)` — ref-counted master duck.
    pub fn duck_master_volume(&mut self, length: f32) {
        self.categories.duck_master(0.0, length);
    }
    /// `MrxSoundCategories.UnduckMasterVolume(length)`.
    pub fn unduck_master_volume(&mut self, length: f32) {
        self.categories.unduck_master(length);
    }

    // ---- Sound.* : music -------------------------------------------------------------------------

    /// `Sound.AddFactionMusic(name)` (`0x005E1800`).
    pub fn add_faction_music(&mut self, name: &str) -> Result<(), MusicError> {
        self.music.add_faction_music(name)
    }
    /// `Sound.AddMusicState(name, p1..p5[, p6])` (`0x005E1FA0` → `0x00600D30`).
    pub fn add_music_state(&mut self, name: &str, params: MusicStateParams) -> Result<(), MusicError> {
        self.music.add_music_state(name, params)
    }
    /// `Sound.AddMusicTransition(from, to, a, b, c)` (`0x005E2110` → `0x00600DF0`).
    pub fn add_music_transition(&mut self, from: &str, to: &str, a: f32, b: i32, c: i32) -> Result<(), MusicError> {
        self.music.add_music_transition(from, to, a, b, c)
    }
    /// `Sound.BindMusicCue(cue, state)` (`0x005E14A0` → `0x00600EB0`).
    pub fn bind_music_cue(&mut self, cue: &str, state: &str) -> Result<(), MusicError> {
        self.music.bind_music_cue(cue, state)
    }
    /// `Sound.ClearMusicCues(state)` (`0x005E1580` → `0x00600F00`).
    pub fn clear_music_cues(&mut self, state: &str) {
        self.music.clear_music_cues(state);
    }
    /// `Sound.TransitionMusic(state)` (`0x005E1600`): ask the current region for a state, which the next
    /// [`update_music`](Self::update_music) takes.
    pub fn transition_music(&mut self, state: &str) -> bool {
        self.music.request_state(state);
        true
    }

    /// One frame of music ([`MusicStateMachine::update`]): `rng` is the game's global random state. Call it
    /// once a frame before [`tick`](Self::tick), as `PgSoundPlayer::Update` runs the manager
    /// (`0x00600450`) right before the cue update (`0x0082EE60`).
    pub fn update_music(&mut self, dt: f32, rng: &mut Lcg) {
        let mut music = std::mem::take(&mut self.music);
        let mut pal = self.rng;
        music.update(dt, rng, &mut pal, self);
        self.rng = pal;
        self.music = music;
    }

    /// [`Self::update_music`] with the music of the queued sources ([`MusicStateMachine::update_with_sources`]). The
    /// listener is the one [`Self::update_listener`] last recorded, so it is called first.
    pub fn update_music_with_sources(
        &mut self,
        dt: f32,
        rng: &mut Lcg,
        transform: &mut dyn FnMut(u32) -> Option<[f32; 3]>,
        queues: &mut dyn SoundQueues,
    ) -> Result<(), String> {
        let listener = self.listener_record.map(|(position, _)| position.to_array());
        let mut music = std::mem::take(&mut self.music);
        let mut pal = self.rng;
        let done = music.update_with_sources(dt, rng, &mut pal, self, SourceFrame { listener, transform, queues });
        self.rng = pal;
        self.music = music;
        done
    }

    /// `Pg.LoadAsset` / `Pg.UnloadAsset` of one of the two music tables, by its type name. Returns
    /// whether `type_name` is one. [`serve_bank_requests`](Self::serve_bank_requests) reads it.
    pub fn request_music_table(&mut self, name: &str, type_name: &str, load: bool) -> bool {
        use mercs2_formats::types::{TYPE_HASH_MUSIC_CUE_TABLE, TYPE_HASH_MUSIC_STATE_MAP};
        let ty = pandemic_hash_m2(type_name);
        let slot = match ty {
            TYPE_HASH_MUSIC_CUE_TABLE => 0,
            TYPE_HASH_MUSIC_STATE_MAP => 1,
            _ => return false,
        };
        self.music_tables[slot] = load.then(|| (ty, name.to_string()));
        true
    }

    /// `0x00607C50`: the decks run while both music tables are in memory. Only the markers are parsed: no
    /// read of the transitions reaches what plays ([`crate::decks`]).
    fn serve_music_tables(
        &mut self,
        fetch: &mut dyn FnMut(u32, u32) -> Result<Option<Vec<u8>>, String>,
    ) -> Result<(), String> {
        let enabled = self.music.decks().enabled();
        match self.music_tables.clone() {
            [Some((ty, name)), Some((ty2, name2))] if !enabled => {
                let (Some(markers), Some(_)) = (fetch(ty, pandemic_hash_m2(&name))?, fetch(ty2, pandemic_hash_m2(&name2))?)
                else {
                    return Ok(());
                };
                let markers = MusicMarkers::parse(&markers).map_err(|e| format!("{name}: {e}"))?;
                println!("[music] {name} and {name2} are in memory: {} marked cues; the decks run", markers.cues.len());
                self.music.attach_tables(markers);
            }
            [None, None] if enabled => {
                let mut music = std::mem::take(&mut self.music);
                music.detach_tables(self);
                self.music = music;
            }
            _ => {}
        }
        Ok(())
    }
    /// `Sound.SetDynamicMusic(enable)` (`FUN_005FB3B0`): writes the regions' `+0x1160` flag.
    pub fn set_dynamic_music(&mut self, enable: bool) {
        self.music.set_dynamic(enable);
    }
    /// `Sound.IsDynamicMusic`.
    pub fn is_dynamic_music(&self) -> bool {
        self.music.is_dynamic()
    }

    // ---- Sound.* : banks -------------------------------------------------------------------------

    /// `Sound.LoadSoundBank(name [, callback])`.
    pub fn load_sound_bank(&mut self, name: &str, cb: Option<CallbackId>) -> bool {
        self.banks.load(name, BankKind::Sound, cb)
    }
    /// `Sound.LoadWaveBank(name [, callback])`.
    pub fn load_wave_bank(&mut self, name: &str, cb: Option<CallbackId>) -> bool {
        self.banks.load(name, BankKind::Wave, cb)
    }
    /// `Sound.LoadBankWithCallback(name, sType, fCallback, tData)`; `kind` comes from `sType`.
    pub fn load_bank_with_callback(&mut self, name: &str, kind: BankKind, cb: CallbackId) -> bool {
        self.banks.load(name, kind, Some(cb))
    }
    /// `Sound.RequestAmbienceBank(name)`.
    pub fn request_ambience_bank(&mut self, name: &str) -> bool {
        self.banks.load(name, BankKind::Ambience, None)
    }
    /// `Sound.UnloadSoundBank` / `UnloadWaveBank` / `UnloadBankWithCallback`.
    pub fn unload_bank(&mut self, name: &str, kind: BankKind, cb: Option<CallbackId>) -> bool {
        self.banks.unload(name, kind, cb)
    }
    /// Whether a bank is currently resident (`BankManager` slot).
    pub fn bank_is_loaded(&self, name: &str) -> bool {
        self.banks.is_loaded(name)
    }

    /// Answer the bank requests from the host's mounted archives: `fetch(type hash, name hash)` returns the
    /// `data` body of that table, `None` when no archive holds it. A wavebank or ambience request reads
    /// the wavebank; a soundbank or temp request the soundbank and the sounddb of the same name, as
    /// `LoadSoundBank` asks for both (`0x00602768`–`0x006027A1`). A request whose tables are all held
    /// becomes resident and completes (`FUN_00603110`); one with a table no archive holds stays loading
    /// for [`BankManager::tick`]'s timeout. Unload requests drop the bank's tables — its sounddb's cues
    /// leave the catalog (`FUN_00835DA0` unlinks the table) — and complete. A table outside the
    /// measured layout is an error naming it.
    pub fn serve_bank_requests(
        &mut self,
        mut fetch: impl FnMut(u32, u32) -> Result<Option<Vec<u8>>, String>,
    ) -> Result<(), String> {
        use crate::sounddb::ASSET_TYPE_SOUNDDB;
        use mercs2_formats::types::{TYPE_HASH_SOUNDBANK, TYPE_HASH_WAVEBANK};
        self.serve_music_tables(&mut fetch)?;
        for key in self.banks.pending_keys() {
            let (hash, kind) = key;
            let name = self.banks.name_of(&key).unwrap_or_default().to_string();
            if self.bank_tables.contains_key(&(hash, kind)) {
                // The tables of this bank are resident for another slot: this one completes without a read.
                self.banks.complete_load_key(&key);
                continue;
            }
            let wanted: &[u32] = match kind {
                BankKind::Wave | BankKind::Ambience => &[TYPE_HASH_WAVEBANK],
                BankKind::Sound | BankKind::Temp => &[TYPE_HASH_SOUNDBANK, ASSET_TYPE_SOUNDDB],
            };
            let mut bodies = Vec::new();
            for &ty in wanted {
                match fetch(ty, hash)? {
                    Some(b) => bodies.push((ty, b)),
                    None => break,
                }
            }
            if bodies.len() != wanted.len() {
                continue;
            }
            let mut tables = Vec::new();
            for (ty, body) in bodies {
                let hash = match ty {
                    TYPE_HASH_WAVEBANK => {
                        let bank = Wavebank::parse(&body).map_err(|e| format!("wavebank {name}: {e}"))?;
                        self.register_wavebank(bank)
                    }
                    TYPE_HASH_SOUNDBANK => {
                        let bank = Soundbank::parse(&body).map_err(|e| format!("soundbank {name}: {e}"))?;
                        let h = bank.bank_hash;
                        self.insert_soundbank(bank);
                        h
                    }
                    _ => {
                        let db = SoundDb::parse(&body).map_err(|e| format!("sounddb {name}: {e}"))?;
                        let h = db.self_hash;
                        self.add_sounddb(&db);
                        h
                    }
                };
                tables.push((ty, hash));
            }
            self.bank_tables.insert((hash, kind), tables);
            self.banks.complete_load_key(&key);
        }
        for key in self.banks.unloading_keys() {
            let (hash, kind) = key;
            let name = self.banks.name_of(&key).unwrap_or_default().to_string();
            self.banks.complete_unload_key(&key);
            // The tables go with the last slot of the bank: a script's and a weapon's slot share them.
            if self.banks.holds(hash, kind) {
                continue;
            }
            for (ty, table) in self.bank_tables.remove(&(hash, kind)).unwrap_or_default() {
                match ty {
                    TYPE_HASH_WAVEBANK => {
                        self.unload_wavebank(table);
                    }
                    TYPE_HASH_SOUNDBANK => {
                        self.unload_soundbank(table);
                    }
                    _ => {
                        if !self.sounddb.remove_table(table) {
                            return Err(format!("bank {name}: its sounddb 0x{table:08X} is not in the catalog"));
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// `0x82364C10` on the bank manager: a wanted bank (the weapon's soundbank or wavebank of `hash`, owner
    /// `owner`). Returns whether the table holds it ([`BankManager::wanted_add`]).
    pub fn wanted_bank_add(&mut self, hash: u32, type_hash: u32, owner: u32) -> bool {
        self.banks.wanted_add(hash, type_hash, owner)
    }
    /// `0x82364CA0` on the bank manager: the wanted banks of `owner` are cleared.
    pub fn wanted_banks_clear_owner(&mut self, owner: u32) {
        self.banks.wanted_clear_owner(owner);
    }
    /// `0x82364ED8`: whether both tables of the bank named by `hash` are resident.
    pub fn bank_loaded_by_hash(&self, hash: u32) -> bool {
        self.banks.is_loaded_by_hash(hash)
    }

    /// Append a sounddb's routing to the catalog, after every table loaded before it (the parser links
    /// the new table at the tail, so for a guid two tables route the first loaded answers, §11.2); the
    /// parameters it declares read 0.0 until set (`FUN_00835B80`, entry constructor `0x008335A0`).
    pub fn add_sounddb(&mut self, db: &SoundDb) {
        for p in &db.params {
            self.global_params.entry(*p).or_insert(0.0);
        }
        self.sounddb.merge(db);
    }

    // ---- Sound.* : stream files & misc -----------------------------------------------------------

    /// `Sound.GetAudioDir` (`FUN_005E4140`): the string the exe keeps at `[0x01176018] + 0x8D`.
    pub fn get_audio_dir(&self) -> &'static str {
        AUDIO_DIR
    }

    /// The game folder the relative paths of `Sound.OpenStreamFile` resolve against: the process's
    /// working directory in retail.
    pub fn set_game_dir(&mut self, dir: std::path::PathBuf) {
        self.streams.set_game_dir(dir);
    }

    /// `Sound.OpenStreamFile(path, alias)` (`FUN_005E4020` → `0x606B40` → `0x035F0000`): the handle of
    /// the file in the stream table ([`StreamTable::open`]). A file that does not open is an error
    /// naming it and its alias.
    pub fn open_stream_file(&mut self, path: &str, alias: &str) -> Result<u32, StreamError> {
        self.streams.open(path, alias)
    }

    /// `Sound.CloseStreamFile(name)` (`FUN_005E40D0` → `0x606C00` → `0x024EE950`): the entry whose path
    /// or alias is `name` is cleared and its file closed ([`StreamTable::close`]). False when no entry
    /// matches.
    pub fn close_stream_file(&mut self, name: &str) -> bool {
        self.streams.close(name)
    }

    /// Entries in use in the stream file table (at most [`crate::stream::TABLE_ENTRIES`]).
    pub fn open_stream_count(&self) -> usize {
        self.streams.count()
    }

    /// The source for the wave at `(wavebank, index)`: its resident samples, or its stream. A streamed
    /// wave opens the bank's `.pws` name in the stream table as `FUN_00837830` does (`0x00837AAF`); a
    /// full table leaves the wave uncreated (`None`, `0x00837AB5` → `0x00837B36`). A `.pws` that cannot
    /// be opened is an error naming it. A wave whose wavebank is no longer resident is an `Err`: its bank was
    /// released after the cue started (the cue's other sounds keep playing).
    fn wave_source(&mut self, wavebank: u32, index: u32, loops: u8) -> Result<Option<PcmSource>, ResolveError> {
        let clip = self.clip(wavebank, index)?;
        let (channels, rate) = (clip.channels as usize, clip.sample_rate);
        let dst_rate = self.mixer.config().sample_rate;
        let src = match clip.stream {
            None => PcmSource::with_rate(clip.samples.clone(), channels, rate, dst_rate),
            Some(range) => {
                let name = self.wavebanks[&wavebank]
                    .stream_name
                    .clone()
                    .unwrap_or_else(|| panic!("wavebank 0x{wavebank:08X} has a streamed clip and no .pws name"));
                let Some(file) = self.streams.wave_open(&name).unwrap_or_else(|e| panic!("{e}")) else {
                    return Ok(None);
                };
                let stream = StreamedPcm::new(
                    &self.streams,
                    file,
                    u64::from(range.offset),
                    u64::from(range.size),
                    channels,
                    u64::from(range.length),
                )
                .unwrap_or_else(|e| panic!("wavebank 0x{wavebank:08X} clip {index}: {e}"));
                PcmSource::streamed(stream, channels, rate, dst_rate)
            }
        };
        Ok(Some(src.with_loops(u32::from(loops))))
    }

    /// `Sound.SetSurvivalMode(enable)`.
    pub fn set_survival_mode(&mut self, enable: bool) {
        self.survival = enable;
    }
    /// `Sound.SetSystemPause(paused)`.
    pub fn set_system_pause(&mut self, paused: bool) {
        self.paused = paused;
    }
    /// The game's time stopping (`true`) or going on: `PgSound::Update` (`0x5FA950`) sets the sound player's pause byte on
    /// the change (`0x5FABE0`), and `PgSoundPlayer::Update` applies it once (`0x607C00`, the change byte `+0x15D`): every
    /// object cue then playing is held or the ones it held resume (`0x6BF210` → `0x835680`), then the crossfading music
    /// decks (`0x6004D0`). A cue started while the game stands is not held.
    pub fn set_game_pause(&mut self, paused: bool) {
        if self.game_paused == paused {
            return;
        }
        self.game_paused = paused;
        let handles: Vec<CueHandle> = if paused {
            let held: Vec<CueHandle> = self.objects.iter().flat_map(|o| o.cues.iter().map(|c| c.handle)).collect();
            self.game_held = held.clone();
            held
        } else {
            std::mem::take(&mut self.game_held)
        };
        for h in handles {
            MusicCues::set_paused(self, h, paused);
        }
        let mut music = std::mem::take(&mut self.music);
        music.set_decks_paused(paused, self);
        self.music = music;
    }

    /// `0x00603E30` on `object`'s emitter record: the object's cues started with `hash` are paused when they were not
    /// held and resumed when they were ([`toggle_object_held`]); a cue the engine no longer holds is left as it was.
    pub fn toggle_object_cues_held(&mut self, object: u64, hash: u32) {
        let Some(record) = self.objects.iter().position(|o| o.object == object) else { return };
        let mut links = std::mem::take(&mut self.objects[record].cues);
        toggle_object_held(&mut links, hash, |handle, arg| {
            if !self.playbacks.iter().any(|p| p.handle == handle) {
                return false;
            }
            MusicCues::set_paused(self, handle, arg & 0xFF != 0);
            true
        });
        self.objects[record].cues = links;
    }

    /// Whether the game's time stands for the sound player ([`Self::set_game_pause`]).
    pub fn game_paused(&self) -> bool {
        self.game_paused
    }

    /// `Sound._GetLibVersion` → 12.0.
    pub fn get_lib_version(&self) -> f32 {
        SOUND_LIB_VERSION
    }

    /// The 9 retail `return 0` stubs (`FUN_006d5640`): `SetSourceEnterMusic`, `SetSourceExitMusic`,
    /// `SetSourceMusicTransition`-adjacent v11 remnants, `AddFadeCategory`, `ClearPitchCategories`,
    /// `AddPitchCategory`, `SetCinematicMode`, `_SummonEd`. Faithful no-ops (not "unimplemented").
    pub fn stub_return_zero(&self) -> i32 {
        0
    }

    // ---- VO.* ------------------------------------------------------------------------------------

    /// `VO.Cue(speaker, cue, …)` with the cue's `m2` hash: arbitrate the line in the [`VoManager`]; on
    /// accept, start the cue through [`cue_sound`](Self::cue_sound), the same path every sound cue takes,
    /// so the line plays the wave its sound data routes the cue to. A cue the sound data does not hold
    /// is accepted and ends as [`VoEnd::Cancel`] at the next [`vo_take_ended`](Self::vo_take_ended).
    /// A pre-empted line's playback is stopped.
    pub fn vo_cue(&mut self, speaker: u64, cue: u32, priority: VoPriority, subtitles: bool, net: bool) -> VoCue {
        let accepted = self.vo.cue(speaker, cue, priority, subtitles, net);
        if matches!(accepted, VoCue::Rejected) {
            self.unplayed.note(cue, "VO: the line in progress outranks it");
            return accepted;
        }
        if let VoCue::Accepted { displaced: Some(old), .. } = &accepted {
            if let Some(h) = old.playback {
                self.stop_sound(h);
            }
        }
        // A refused cue is recorded by `cue_sound`; its line has no playback, so it ends as cancelled.
        if let Ok(handle) = self.cue_sound(cue, None) {
            self.vo.set_active_playback(handle);
        }
        accepted
    }
    /// `VO.Cancel(speaker, cue)`: the active line matching [`VoManager::cancel`] stops its playback.
    /// Returns the line that was cancelled.
    pub fn vo_cancel(&mut self, speaker: u64, cue: u32) -> Option<VoLine> {
        let line = self.vo.cancel(speaker, cue)?;
        if let Some(h) = line.playback {
            self.stop_sound(h);
        }
        Some(line)
    }
    /// `VO.CancelAll`: stop the active line's playback. Returns the line that was cancelled.
    pub fn vo_cancel_all(&mut self) -> Option<VoLine> {
        let line = self.vo.cancel_all()?;
        if let Some(h) = line.playback {
            self.stop_sound(h);
        }
        Some(line)
    }
    /// The active line's end, once its playback is done (or at once when it has none): removes the
    /// line and returns its id with how it ended. `None` while the line still plays.
    pub fn vo_take_ended(&mut self) -> Option<(u32, VoEnd)> {
        let line = self.vo.active()?;
        let end = match line.playback {
            None => VoEnd::Cancel,
            Some(h) if self.cue_is_playing(h) => return None,
            Some(_) => VoEnd::Complete,
        };
        let id = line.id;
        self.vo.clear_active();
        Some((id, end))
    }
    /// `VO.Pause` / `VO.Unpause`.
    pub fn vo_set_paused(&mut self, paused: bool) {
        self.vo.set_paused(paused);
    }
    /// `VO.SetCinematicMode(enable)`.
    pub fn vo_set_cinematic_mode(&mut self, enable: bool) {
        self.vo.set_cinematic_mode(enable);
    }
    /// The active line.
    pub fn vo_line(&self) -> Option<&VoLine> {
        self.vo.active()
    }
    /// Whether a VO line is currently active (test/introspection seam).
    pub fn vo_is_active(&self) -> bool {
        self.vo.is_active()
    }
    /// The current VO cinematic-mode flag.
    pub fn vo_cinematic_mode(&self) -> bool {
        self.vo.cinematic_mode()
    }

    // ---- frame + mix -----------------------------------------------------------------------------

    /// What the engine holds now.
    pub fn held(&self) -> Held {
        let instances = |p: &Playback| usize::from(p.single.is_some()) + p.tracks.iter().map(|t| t.sounds.instances.len()).sum::<usize>();
        let streams = self.streams.worker().lock().expect("the worker's lock is never held across a panic");
        Held {
            cues: self.playbacks.len(),
            instances: self.playbacks.iter().map(instances).sum(),
            voices: self.pool.active_count(),
            waves: self.pool.waves_in_use(),
            sources: self.mixer.active_sources(),
            emitters: self.mixer.emitter_count(),
            holders: self.holders.len(),
            objects: self.objects.len(),
            queued_reads: streams.queued(),
            free_stream_nodes: streams.free_nodes(),
        }
    }

    /// The Pg update umbrella (`FUN_005fa950` + `FUN_006073c0`) once per sim tick: advance category
    /// fades, the bank load machine, and the voice FSMs. Sample mixing runs on
    /// its own cadence via [`render_tick`](Self::render_tick).
    pub fn tick(&mut self, dt: f32) {
        self.categories.tick(dt);
        // FUN_0082EE60's order: poll the stream reads, walk the cues (which opens new waves), step the waves.
        self.streams.worker().lock().expect("the worker's lock is never held across a panic").poll();
        for (name, kind) in self.banks.tick(dt) {
            println!(
                "[audio] bank {name} ({kind:?}): no mounted WAD holds it; released after {} s with its callback, as FUN_00601FB0 does",
                crate::banks::LOAD_TIMEOUT
            );
        }
        if !self.paused {
            self.advance_playbacks(dt);
            // The voices the pool's step may give a wave or refuse one: those not yet started or waiting, and any
            // resumed without one. The bookkeeping after the hand-out reads them.
            let due: Vec<VoiceId> = self
                .pool
                .iter_active()
                .filter(|v| match v.state {
                    InstanceState::StartDelay | InstanceState::Starting | InstanceState::CreatingWave => true,
                    InstanceState::Playing | InstanceState::Looping | InstanceState::Ducked => !self.pool.holds_wave(v.id),
                    _ => false,
                })
                .map(|v| v.id)
                .collect();
            // `FUN_00836c70`'s voices, in the order their waves are made; each is handed out whole before the next
            // (`0x00837830` runs from start to end for one instance). The sources of the dead go first: that gives back
            // their read buffers. The exe lets each go where its walk reaches it (`0x008401D3`).
            let starting = self.pool.step(dt);
            self.detach_sources();
            self.hand_out_waves(&starting);
            self.sync_waves(&due);
        }
        // An emitter's source goes with its holder: a cue's own with the cue, an object's with its record. A child cue
        // can outlive the cue whose emitter it has (a cue loop starts a track's child again), and its instances may
        // still be waiting for a wave.
        let (holders, playbacks) = (&self.holders, &self.playbacks);
        let named = |key: u32| {
            playbacks.iter().any(|p| {
                let tracks = p.tracks.iter().flat_map(|t| t.sounds.instances.iter());
                p.single.iter().chain(tracks).any(|i| i.positional && i.voice.is_some() && i.emitter == key)
            })
        };
        self.mixer.retain_emitters(|key| holders.contains_key(&key) || named(key));
        self.streams.worker().lock().expect("the worker's lock is never held across a panic").step_waves();
    }

    // ---- cue playback (FUN_00835060 / FUN_0083c070 / FUN_0083fee0 / FUN_008369e0) ----------------

    /// The cue list walk of `FUN_0082ee60`: every started cue in start order, including cues started
    /// during the walk (a child is appended and advances in the same frame). A cue the walk finds done gives its
    /// cue instance back at once (`0x0082EEC1`..`0x0082EF43`), so a later cue of the walk can take it; one that
    /// a later cue finishes is given back at the next walk.
    fn advance_playbacks(&mut self, dt: f32) {
        let mut i = 0;
        while i < self.playbacks.len() {
            let mut pb = self.take_playback(i);
            self.advance(&mut pb, dt);
            if pb.state != RunState::Done {
                self.playbacks[i] = pb;
                i += 1;
                continue;
            }
            // A cue that started at a position owns its emitter (its key is its handle; a child's and an
            // object cue's are not): the emitter goes with it.
            if pb.emitter == pb.handle.0 {
                self.holders.remove(&pb.emitter);
            }
            self.playbacks.remove(i);
        }
    }

    /// Take playback `i` out for mutation, leaving an inert placeholder (handle 0 is never issued).
    fn take_playback(&mut self, i: usize) -> Playback {
        let placeholder = Playback {
            handle: CueHandle(0),
            resolved: ResolvedCue { soundbank: 0, cue_index: 0, gain: 0.0, multitrack: None, sounds: Vec::new() },
            req: VoiceRequest::default(),
            position: None,
            params: HashMap::new(),
            direct: None,
            state: RunState::Done,
            single_state: 2,
            single: None,
            loop_count: 0,
            cue_time: 0.0,
            cue_automation: AutomationState::default(),
            cue_last: AutomationOutput::default(),
            tracks: Vec::new(),
            child: None,
            parent: None,
            emitter: 0,
            control: CueControl::default(),
        };
        std::mem::replace(&mut self.playbacks[i], placeholder)
    }

    /// Whether a child start ended with the child already finished: the start failed, or the child's
    /// play-probability draw dropped it — either way the engine ran the parent's completion callback
    /// inside the start. With no cue instance free no callback runs.
    fn finished_at_start(&self, start: &ChildStart) -> bool {
        match start {
            ChildStart::Started(h) => !self.cue_is_playing(*h),
            ChildStart::Failed => true,
            ChildStart::NoInstance => false,
        }
    }

    /// `FUN_00835850`: a cue finishes — its parent's completion callback runs.
    fn finish(&mut self, pb: &Playback) {
        if let Some(parent) = pb.parent {
            self.child_finished(parent);
        }
    }

    /// A child cue finished: `LAB_0083c550` (a track's child: the track is done, its child −1) or
    /// `LAB_008359a0` (the cue's child: the cue is done and finishes).
    fn child_finished(&mut self, (handle, track): (CueHandle, Option<usize>)) {
        let Some(i) = self.playbacks.iter().position(|p| p.handle == handle) else { return };
        match track {
            Some(t) => {
                let tr = &mut self.playbacks[i].tracks[t];
                tr.state = RunState::Done;
                tr.child = None;
            }
            None => {
                let mut pb = self.take_playback(i);
                pb.state = RunState::Done;
                self.finish(&pb);
                self.playbacks[i] = pb;
            }
        }
    }

    /// Whether a voice has yet to end. One waiting for a wave has no source and is live.
    fn voice_live(&self, id: VoiceId) -> bool {
        self.pool.get(id).is_some_and(|v| v.state != InstanceState::Free && !v.state.is_terminal())
    }

    /// `FUN_00835060`: one frame of a started cue.
    fn advance(&mut self, pb: &mut Playback, dt: f32) {
        if pb.state == RunState::Done || pb.control.paused || pb.control.unreleased {
            return;
        }
        if let Some(id) = pb.direct {
            if !self.voice_live(id) {
                pb.state = RunState::Done;
            }
            return;
        }
        let Some(m) = pb.resolved.multitrack.clone() else {
            self.advance_single(pb, dt);
            return;
        };
        let params = pb.params.clone();
        let globals = self.global_params.clone();
        let cx = CueContext { m: &m, params: &params, globals: &globals };
        // The cue block, from the previous frame's cue automation.
        let block = Block {
            volume: pb.control.volume(clamp01(pb.resolved.gain * pb.cue_last.volume)),
            pitch: pb.cue_last.pitch,
            channels: pb.cue_last.channels,
        };
        if pb.state == RunState::WaitingChild {
            let over = override_of(&pb.cue_last);
            if self.advance_tracks(pb, &cx, dt, Drive { block, over }) && pb.child.is_none() {
                pb.state = RunState::Done;
                self.finish(pb);
            }
            return;
        }
        let looped = pb.loop_count != 0;
        let mut dt_tracks = dt;
        if looped && pb.cue_time + dt >= m.unknown_20 {
            let (start, end) = (m.unknown_1c, m.unknown_20);
            pb.cue_automation.rewind(&m.events, start);
            let raw = Block::of(&pb.cue_last);
            let over = override_of(&pb.cue_last);
            let rem = end - pb.cue_time;
            for t in 0..m.tracks.len() {
                self.loop_restart(pb, &m, t, (start, end), rem, Drive { block: raw, over });
            }
            let d = (pb.cue_time + dt) - end;
            pb.cue_time = start + d;
            dt_tracks = d;
            if pb.loop_count != 0xFF {
                pb.loop_count -= 1;
            }
        } else {
            pb.cue_time += dt;
        }
        let value = |p: u32| Ok(param_value(&m, &params, &globals, p));
        pb.cue_last = pb
            .cue_automation
            .step(&m.events, &m.curves, pb.cue_time, &value, &mut self.rng)
            .expect("automation was validated when the cue started");
        let over = override_of(&pb.cue_last);
        if !self.advance_tracks(pb, &cx, dt_tracks, Drive { block, over }) || looped {
            return;
        }
        if let Some(guid) = pb.cue_automation.child_cue() {
            let start = self.start_child(guid, pb.position, (pb.handle, None), pb.emitter);
            if self.finished_at_start(&start) {
                // LAB_008359a0 ran inside the start; FUN_00835060 then sets state 3 regardless.
                self.finish(pb);
            }
            pb.child = start.handle();
            pb.state = RunState::WaitingChild;
            return;
        }
        pb.state = RunState::Done;
        self.finish(pb);
    }

    /// The single-track path of `FUN_00835060` (`FUN_0083bec0`): start the one instance, update it
    /// with `{clamp01(cue gain), 0, 1.0 × 6}`, and be done on the update after it finishes.
    fn advance_single(&mut self, pb: &mut Playback, dt: f32) {
        let volume = pb.control.volume(clamp01(pb.resolved.gain * 1.0));
        let block = Block { volume, pitch: 0.0, channels: [1.0; 6] };
        if pb.single_state == 0 && pb.single.is_none() {
            pb.single = Some(self.start_instance(pb, 0, None));
        }
        match pb.single {
            Some(mut inst) if !inst.finished => {
                self.update_instance(&mut inst, block, None, dt);
                pb.single = Some(inst);
            }
            _ => {
                pb.single = None;
                pb.single_state = 2;
            }
        }
        if pb.single_state == 2 {
            pb.state = RunState::Done;
            self.finish(pb);
        }
    }

    /// Advance every track in order; whether all of them are done.
    fn advance_tracks(&mut self, pb: &mut Playback, cx: &CueContext, dt: f32, cue: Drive) -> bool {
        let mut all_done = true;
        for t in 0..cx.m.tracks.len() {
            self.advance_track(pb, cx, t, dt, cue);
            all_done &= pb.tracks[t].state == RunState::Done;
        }
        all_done
    }

    /// `FUN_0083c070`: one frame of track `t`, under the cue's block and override.
    fn advance_track(&mut self, pb: &mut Playback, cx: &CueContext, t: usize, dt: f32, cue: Drive) {
        let (m, block, cue_over) = (cx.m, cue.block, cue.over);
        let track = &m.tracks[t];
        let looped = pb.tracks[t].loop_count != 0;
        let old = pb.tracks[t].time;
        let mut dt = dt;
        if old + dt >= track.unknown_08 && looped {
            let last = pb.tracks[t].last;
            let lb = Block { volume: last.volume * block.volume, pitch: last.pitch + block.pitch, channels: block.channels };
            let over = cue_over.or(override_of(&last));
            let (start, end) = (track.unknown_04, track.unknown_08);
            self.loop_restart(pb, m, t, (start, end), end - old, Drive { block: lb, over });
            let d = (dt + old) - end;
            let tr = &mut pb.tracks[t];
            tr.time = start + d;
            dt = d;
            if tr.loop_count != 0xFF {
                tr.loop_count -= 1;
            }
        } else {
            pb.tracks[t].time = old + dt;
        }
        let value = |p: u32| Ok(param_value(m, cx.params, cx.globals, p));
        let time = pb.tracks[t].time;
        let out = pb.tracks[t]
            .automation
            .step(&track.automation, &m.curves, time, &value, &mut self.rng)
            .expect("automation was validated when the cue started");
        pb.tracks[t].last = out;
        let mut channels = block.channels;
        for (c, o) in channels.iter_mut().zip(out.channels) {
            *c *= o;
        }
        let b = Block { volume: out.volume * block.volume, pitch: out.pitch + block.pitch, channels };
        let over = cue_over.or(override_of(&out));
        self.fire_and_update(pb, m, t, (time, dt), Drive { block: b, over });

        let tr = &pb.tracks[t];
        let sounds_done = tr.sounds.state == ListState::Done;
        let ready = if !looped && sounds_done {
            if tr.state == RunState::Playing {
                match tr.automation.child_cue() {
                    Some(guid) => {
                        let start = self.start_child(guid, pb.position, (pb.handle, Some(t)), pb.emitter);
                        let fired = self.finished_at_start(&start);
                        let tr = &mut pb.tracks[t];
                        tr.child = start.handle();
                        // A start that finished at once already ran LAB_0083c550 (state 2).
                        tr.state = if fired { RunState::Done } else { RunState::WaitingChild };
                    }
                    None => pb.tracks[t].state = RunState::Done,
                }
                return;
            }
            tr.state == RunState::WaitingChild
        } else {
            if tr.state != RunState::WaitingChild {
                return;
            }
            sounds_done
        };
        if ready && pb.tracks[t].child.is_none() {
            pb.tracks[t].state = RunState::Done;
        }
    }

    /// `FUN_0083c3c0`: a loop restart of track `t` — fire what starts by the loop end and update the
    /// instances, rewind the automation and the sounds to the loop start, and mark the track playing.
    fn loop_restart(
        &mut self,
        pb: &mut Playback,
        m: &MultiTrackCue,
        t: usize,
        (start, end): (f32, f32),
        dt: f32,
        drive: Drive,
    ) {
        self.fire_and_update(pb, m, t, (end, dt), drive);
        let track = &m.tracks[t];
        let starts: Vec<f32> = track.sounds.iter().map(|s| s.start_s).collect();
        let tr = &mut pb.tracks[t];
        tr.automation.rewind(&track.automation, start);
        tr.sounds.rewind(&starts, start);
        tr.state = RunState::Playing;
    }

    /// `FUN_0083fee0`: fire track `t`'s sounds that start by `time`, then drop the instances that
    /// finished on an earlier update and update the rest with the block (after the override block, if
    /// any) and `dt`, and move the list state on.
    fn fire_and_update(&mut self, pb: &mut Playback, m: &MultiTrackCue, t: usize, (time, dt): (f32, f32), drive: Drive) {
        let (block, over) = (drive.block, drive.over);
        let base: usize = m.tracks[..t].iter().map(|x| x.sounds.len()).sum();
        let n = m.tracks[t].sounds.len();
        if pb.tracks[t].sounds.state == ListState::Firing {
            for k in pb.tracks[t].sounds.next..n {
                if m.tracks[t].sounds[k].start_s <= time {
                    let inst = self.start_instance(pb, base + k, over);
                    let list = &mut pb.tracks[t].sounds;
                    list.instances.push(inst);
                    list.next = k + 1;
                }
            }
        }
        let filter = Some(pb.cue_automation.filter_params());
        let mut kept = Vec::with_capacity(pb.tracks[t].sounds.instances.len());
        for mut inst in std::mem::take(&mut pb.tracks[t].sounds.instances) {
            if inst.finished {
                continue;
            }
            if let Some((v, p)) = over {
                inst.volume = v;
                inst.pitch = p;
                inst.channels = [1.0; 6];
            }
            self.update_instance(&mut inst, block, filter, dt);
            kept.push(inst);
        }
        let list = &mut pb.tracks[t].sounds;
        list.instances = kept;
        match list.state {
            ListState::Firing if list.instances.is_empty() && list.next == n => list.state = ListState::Fired,
            ListState::Fired if list.instances.is_empty() => list.state = ListState::Done,
            _ => {}
        }
    }

    /// `FUN_00840280` / `FUN_008369e0`: start an instance of sound `s` — pick its entry and the
    /// entry group's wave, draw the base pitch, volume and start delay, and take a voice. An instance
    /// whose pick finds nothing starts finished.
    fn start_instance(&mut self, pb: &Playback, s: usize, over: Option<(f32, f32)>) -> Instance {
        let mut inst = Instance {
            voice: None,
            wave: None,
            volume: 1.0,
            pitch: 0.0,
            channels: [1.0; 6],
            delay_s: 0.0,
            elapsed_s: 0.0,
            loop_count: 0,
            priority: 0.0,
            // The first instance of the cue's first track takes the cue's start seconds (`0x0083C500`).
            start_s: if s == 0 { pb.control.start_s } else { 0.0 },
            rate: 0,
            filter: None,
            positional: false,
            wave3d: None,
            emitter: pb.emitter,
            filtered: false,
            finished: true,
        };
        let sound = &pb.resolved.sounds[s];
        let choice = match sound.selection {
            None => Some(0),
            Some((mode, slot)) => {
                let weights: Vec<f32> = sound.choices.iter().map(|c| c.weight).collect();
                let st = self.slot_state.entry((pb.resolved.soundbank, pb.resolved.cue_index, slot)).or_insert(STATE_INIT);
                select::pick(mode, &weights, st, &mut self.rng)
            }
        };
        let Some(choice) = choice.and_then(|i| sound.choices.get(i)) else { return inst };
        let wave = match choice.selection {
            None => Some(0),
            Some(mode) => {
                let weights: Vec<f32> = choice.waves.iter().map(|w| w.weight).collect();
                let st = self.group_state.entry((choice.soundbank, choice.group_index)).or_insert(STATE_INIT);
                select::pick(mode, &weights, st, &mut self.rng)
            }
        };
        let Some(wave) = wave.and_then(|i| choice.waves.get(i)).copied() else { return inst };
        let start = choice.instance.start(&mut self.rng);
        let clip_rate = match self.clip(wave.wavebank, wave.index) {
            Ok(clip) => clip.sample_rate,
            // The bank was released after the cue started. A loop takes its instance all the same and waits for the
            // bank (`0x00837C30`, `0x00837759`); its rate is read when the bank is back. The exe also releases a
            // started cue when its bank is unloaded (`0x0082F8A0`), which is not ported (STANDINS 155).
            Err(_) if choice.loop_byte == 0xFF => 0,
            Err(e) => {
                // This sound finishes without playing.
                self.unplayed.note(pb.req.cue_guid, format_args!("sound {s} does not play: {e}"));
                return inst;
            }
        };
        let delay_s = pb.req.start_delay + start.delay_s;
        inst.positional = choice.positional && pb.req.positional;
        if inst.positional {
            // The instance's emitter source (FUN_00837830) takes its holder's position and velocity
            // as they are now — the emitter may have moved since the cue started. Its wave takes the
            // group's 3D parameters.
            let h = *self.holders.get(&inst.emitter).expect("a positional cue's emitter has a holder");
            self.mixer.set_emitter(inst.emitter, h.position, h.velocity);
            inst.wave3d = Some(choice.wave3d);
        }
        inst.loop_count = choice.loop_byte;
        inst.priority = choice.priority;
        inst.rate = clip_rate;
        // FUN_00839db0 (wave vtable +0x7C, at CreateWave): a filter when one of the cue's first C event
        // records (C = its curve count) is kind 9.
        inst.filtered = pb
            .resolved
            .multitrack
            .as_ref()
            .is_some_and(|m| m.events.iter().take(m.curves.len()).any(|e| matches!(e, Automation::Kind9 { .. })));
        let looping = inst.loop_count == 0xFF;
        let req = VoiceRequest { start_delay: delay_s, positional: inst.positional, looping, ..pb.req.clone() };
        let Some(id) = self.pool.acquire(&req) else {
            // No instance is free (0x00834660 returns 0): nothing starts and nothing tries again.
            self.unplayed.note(req.cue_guid, CueError::Outranked);
            return inst;
        };
        let volume = self.wave_volume(&inst);
        self.pool.set_wave_priority(id, inst.priority, volume);
        // Its source is made when the voice wins a wave ([`Self::sync_waves`]): `0x00837830` opens a stream only then.
        inst.voice = Some(id);
        inst.wave = Some(InstanceWave { wavebank: wave.wavebank, index: wave.index, clip_rate });
        inst.volume = start.volume;
        inst.pitch = start.pitch;
        inst.delay_s = delay_s;
        inst.finished = false;
        if let Some((v, p)) = over {
            inst.volume = v;
            inst.pitch = p;
        }
        inst
    }

    /// `FUN_00836c70`: multiply the instance's channel multipliers by the block's, give its voice
    /// `base volume × block volume`, `base pitch + block pitch` and its six channel multipliers, and
    /// mark it finished once its voice has ended — or, with no voice (no wave picked, or its stream did not open:
    /// the exe ends it, state 2 at `0x0083786A` / `0x00837B36`), once its start delay has passed. A positional wave
    /// out of range is given back (the MaxDistCheck pass, `0x00837C50`).
    fn update_instance(&mut self, inst: &mut Instance, block: Block, filter: Option<(f32, f32)>, dt: f32) {
        for (c, b) in inst.channels.iter_mut().zip(block.channels) {
            *c *= b;
        }
        inst.elapsed_s += dt;
        let (Some(id), Some(mut wave)) = (inst.voice, inst.wave) else {
            if inst.elapsed_s >= inst.delay_s {
                inst.finished = true;
            }
            return;
        };
        if wave.clip_rate == 0 {
            if let Ok(clip) = self.clip(wave.wavebank, wave.index) {
                wave.clip_rate = clip.sample_rate;
                inst.wave = Some(wave);
            }
        }
        // The exe drops the cached distance volume after every update (0x0082F0A4), so it is this frame's.
        let volume = self.wave_volume(inst);
        self.pool.set_wave_priority(id, inst.priority, volume);
        let playing = |s: InstanceState| matches!(s, InstanceState::Playing | InstanceState::Looping);
        if volume <= 0.0 && self.pool.get(id).is_some_and(|v| playing(v.state)) {
            self.pool.steal_wave(id);
        }
        if let Some(v) = self.pool.get_mut(id) {
            v.gain = inst.volume * block.volume;
        }
        inst.rate = pitched_rate(wave.clip_rate, inst.pitch + block.pitch);
        inst.filter = filter;
        if self.mixer.is_attached(id) {
            self.submit_values(id, inst);
        }
        if !self.voice_live(id) {
            inst.finished = true;
            inst.voice = None;
        }
    }

    /// Give a voice's source what its instance's latest update computed for its wave.
    fn submit_values(&mut self, id: VoiceId, inst: &Instance) {
        self.mixer
            .set_source_rate(id, inst.rate)
            .expect("playback voices carry PCM sources built at the mixer rate");
        // Wave vtable +0x10C for the six outputs.
        self.mixer.set_output_channels(id, inst.channels);
        // FUN_0083e5c0: the filter takes the cue's kind-9 outputs.
        if let (true, Some((a, b))) = (inst.filtered, inst.filter) {
            self.mixer.set_filter_params(id, a, b);
        }
    }

    /// `FUN_00837F00`: a positional instance's distance volume to listener 0; 1.0 for any other.
    fn wave_volume(&self, inst: &Instance) -> f32 {
        let (true, Some(w)) = (inst.positional, inst.wave3d) else { return 1.0 };
        let Some(holder) = self.holders.get(&inst.emitter) else { return 1.0 };
        let distance = crate::spatial::listener_distance(holder.position, self.listeners.mix_listener());
        crate::spatial::distance_volume(distance, w.min_distance, w.max_distance, w.exponent)
    }

    /// Give voice `id` a new source for `wave`, from the instance's start. `false` when none can be made (the
    /// stream table is full, or the bank is gone): a looping voice waits and tries again, any other is over
    /// ([`VoicePool::fail_wave`]).
    fn attach_wave(&mut self, id: VoiceId, inst: &Instance, wave: InstanceWave, cue: u32) -> bool {
        match self.wave_source(wave.wavebank, wave.index, inst.loop_count) {
            Ok(Some(mut src)) => {
                if inst.start_s != 0.0 {
                    src.seek(inst.start_s);
                }
                self.mixer.attach_pcm(id, src);
                self.wire_voice(id, inst);
                return true;
            }
            Ok(None) => {
                self.unplayed.note(cue, STREAM_TABLE_FULL);
            }
            Err(e) => {
                self.unplayed.note(cue, e);
            }
        }
        self.pool.fail_wave(id);
        false
    }

    /// The sources that go before any wave is handed out: a free slot's, and an instance's whose voice holds no wave (a
    /// reaped voice's, or one whose wave was given up). A dead stream's read buffers go with it; its stream table
    /// entry stays until the file is closed. A voice with no instance (an explicit source's direct voice) keeps its source, as it has none to rebuild.
    fn detach_sources(&mut self) {
        for i in 0..self.pool.capacity() as u32 {
            let id = VoiceId(i);
            if self.pool.get(id).is_some_and(|v| v.state == InstanceState::Free) {
                self.mixer.detach(id);
            }
        }
        for pb in &self.playbacks {
            let tracks = pb.tracks.iter().flat_map(|t| t.sounds.instances.iter());
            for inst in pb.single.iter().chain(tracks) {
                if let Some(id) = inst.voice {
                    if !self.pool.holds_wave(id) {
                        self.mixer.detach(id);
                    }
                }
            }
        }
    }

    /// `PalSoundInstance::CreateWave` (`0x00837830`) for each voice [`VoicePool::step`] answered, in that order, each one
    /// whole before the next is looked at. The clip is looked up first (`0x00837874`): one that is not resident refuses
    /// the voice with no wave taken and no steal (`0x00837C30`), and the instance is noted as unplayed. Otherwise the
    /// pool gives the voice a wave, or takes one from the voice it steals from, whose source goes at once. A voice that
    /// holds a wave gets its source, which opens the clip's stream (`0x00837AAF`); one whose stream does not open gives
    /// its wave back before the next voice is looked at (`0x00837B36`, `0x00837D50`). A voice with no instance only
    /// takes its wave.
    fn hand_out_waves(&mut self, starting: &[VoiceId]) {
        let mut playbacks = std::mem::take(&mut self.playbacks);
        for &id in starting {
            let refusal = match owner_of(&playbacks, id) {
                Some((cue, inst)) => inst.wave.and_then(|w| self.clip(w.wavebank, w.index).err().map(|e| (cue, e, inst.loop_count))),
                None => None,
            };
            if let Some((cue, e, loops)) = refusal {
                self.unplayed.note(cue, e);
                self.pool.fail_wave(id);
                if loops != 0xFF {
                    if let Some((_, inst)) = owner_mut(&mut playbacks, id) {
                        inst.voice = None;
                    }
                }
                continue;
            }
            if let Some(victim) = self.pool.create_wave(id) {
                if owner_of(&playbacks, victim).is_some() {
                    self.mixer.detach(victim);
                }
            }
            if !self.pool.holds_wave(id) {
                continue;
            }
            if let Some((cue, inst)) = owner_mut(&mut playbacks, id) {
                let Some(wave) = inst.wave else { continue };
                if !self.mixer.is_attached(id) && self.voice_live(id) {
                    if self.attach_wave(id, inst, wave, cue) {
                        self.submit_values(id, inst);
                    } else if inst.loop_count != 0xFF {
                        inst.voice = None;
                    }
                }
            }
        }
        self.playbacks = playbacks;
    }

    /// After the hand-out: a playback forgets a voice the pool has reaped, and an instance whose voice was due and ended
    /// without a wave notes why (`NO_WAVE`). `due` holds the voices that could get a wave in that tick.
    fn sync_waves(&mut self, due: &[VoiceId]) {
        let mut playbacks = std::mem::take(&mut self.playbacks);
        for pb in &mut playbacks {
            let free = |pool: &VoicePool, id| pool.get(id).is_none_or(|v| v.state == InstanceState::Free);
            if pb.direct.is_some_and(|id| free(&self.pool, id)) {
                pb.direct = None;
                pb.state = RunState::Done;
            }
            let tracks = pb.tracks.iter_mut().flat_map(|t| t.sounds.instances.iter_mut());
            for inst in pb.single.iter_mut().chain(tracks) {
                let Some(id) = inst.voice else { continue };
                if free(&self.pool, id) {
                    inst.voice = None;
                } else if !self.pool.holds_wave(id)
                    && due.contains(&id)
                    && self.pool.get(id).is_some_and(|v| v.state == InstanceState::Finished)
                {
                    self.unplayed.note(pb.req.cue_guid, NO_WAVE);
                }
            }
        }
        self.playbacks = playbacks;
    }

    /// Route a new wave through its source (its emitter's when positional, else the shared 2D one) and
    /// give it the cue's filter when it carries one.
    fn wire_voice(&mut self, id: VoiceId, inst: &Instance) {
        if inst.positional {
            self.mixer.set_source(id, SourceKey::Emitter(inst.emitter));
            self.mixer.set_wave_3d(id, inst.wave3d.expect("a positional instance has its group's 3D parameters"));
        }
        if inst.filtered {
            self.mixer.add_filter(id);
        }
    }

    /// One mixer-thread tick (`FUN_00831ee0` / `FUN_00836610`): render one 45 ms block, submit it to
    /// the sink, and return it. Runs headless (sink = [`NullSink`]) or to a device.
    pub fn render_tick(&mut self) -> Vec<i16> {
        let frames = self.mixer.frames_per_tick();
        self.render(frames)
    }

    /// Render exactly `frames` frames into a fresh buffer (interleaved int16), submit to the sink, and
    /// return it. The category mixer supplies per-category gain (`master × category`).
    pub fn render(&mut self, frames: usize) -> Vec<i16> {
        let ch = self.mixer.config().channels;
        let mut out = vec![0i16; frames * ch];
        let cats = &self.categories;
        self.mixer.set_listener(*self.listeners.mix_listener());
        self.mixer
            .mix(&mut self.pool, &mut out, |cat| cats.effective_gain(cat));
        self.sink.submit(&out);
        out
    }
}

impl AudioEngine {
    fn control_mut(&mut self, handle: CueHandle) -> Option<&mut CueControl> {
        self.playbacks.iter_mut().find(|p| p.handle == handle).map(|p| &mut p.control)
    }
}

/// The music decks play their cues through the same cue start and playback as every other sound.
impl MusicCues for AudioEngine {
    fn start_held(&mut self, cue: u32) -> Option<CueHandle> {
        if cue == 0 {
            return None;
        }
        let handle = self.cue_sound(cue, None).ok()?;
        if let Some(c) = self.control_mut(handle) {
            c.unreleased = true;
        }
        Some(handle)
    }
    fn release(&mut self, handle: CueHandle) {
        if let Some(c) = self.control_mut(handle) {
            c.unreleased = false;
        }
    }
    fn is_playing(&self, handle: CueHandle) -> bool {
        self.cue_is_playing(handle)
    }
    fn position(&self, handle: CueHandle) -> f32 {
        self.cue_voices(handle).first().and_then(|id| self.mixer.position(*id)).unwrap_or(0.0)
    }
    fn seek(&mut self, handle: CueHandle, seconds: f32) {
        if let Some(c) = self.control_mut(handle) {
            c.start_s = seconds;
        }
    }
    fn set_level(&mut self, handle: CueHandle, level: f32) {
        if let Some(c) = self.control_mut(handle) {
            c.level = clamp01(level);
        }
    }
    fn set_paused(&mut self, handle: CueHandle, paused: bool) {
        for id in self.cue_voices(handle) {
            if !paused {
                self.pool.resume(id);
            // A looping voice waiting for a wave takes none while its cue is paused.
            } else if self.pool.get(id).is_some_and(|v| v.state.is_audible() || (v.state == InstanceState::CreatingWave && v.looping)) {
                self.pool.pause(id);
            }
        }
        if let Some(c) = self.control_mut(handle) {
            c.paused = paused;
        }
    }
    fn stop(&mut self, handle: CueHandle) {
        self.stop_sound(handle);
    }
}

/// The engine seeds its generator from the low 32 bits of `QueryPerformanceCounter` at init (see
/// [`crate::select`]); this engine seeds from the wall clock, the same kind of per-run value (the
/// counter's own value and frequency are the machine's). [`AudioEngine::set_rng_seed`] fixes it.
fn clock_seed() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("the system clock reads before 1970")
        .as_nanos() as u32
}

/// What a multi-track cue's frame reads: its body and its parameter values.
struct CueContext<'a> {
    m: &'a MultiTrackCue,
    params: &'a HashMap<u32, f32>,
    globals: &'a HashMap<u32, f32>,
}

/// A block and the override block (volume, pitch) that goes with it, if any.
#[derive(Clone, Copy)]
struct Drive {
    block: Block,
    over: Option<(f32, f32)>,
}

/// The override block of an automation step, when a non-zero-mode ramp is active.
fn override_of(out: &AutomationOutput) -> Option<(f32, f32)> {
    out.override_active.then_some((out.override_volume, out.override_pitch))
}

/// Refuse a value that lies past the last point of a curve over `param` in `m`.
fn check_curves(m: &MultiTrackCue, param: u32, value: f32) -> Result<(), CueError> {
    for a in m.events.iter().chain(m.curves.iter()).chain(m.tracks.iter().flat_map(|t| t.automation.iter())) {
        if let Automation::Curve { param: p, points, .. } = a {
            if *p != param {
                continue;
            }
            crate::automation::curve(points, param, value).map_err(CueError::Automation)?;
        }
    }
    Ok(())
}

/// A curve parameter's value: a cue-local one (in the cue's parameter list) from the values given at
/// start, 0.0 until one is given (the cue start's `FUN_00838D00`, `0x00838D4B`); else the global table,
/// −1.0 when absent (`FUN_008349d0`, `FUN_0082f170`).
fn param_value(m: &MultiTrackCue, local: &HashMap<u32, f32>, globals: &HashMap<u32, f32>, param: u32) -> f32 {
    if m.params.contains(&param) {
        local.get(&param).copied().unwrap_or(0.0)
    } else {
        globals.get(&param).copied().unwrap_or(-1.0)
    }
}

#[cfg(test)]
mod playback_tests {
    use super::*;
    use crate::encode::{
        build_general, CueBodySpec, CueDef, EncodedBank, GroupFormSpec, GroupHeadParams, GroupSpec, MultiGroupParams,
        Pcm16, TablesSpec, WaveSpec,
    };
    use crate::multitrack::{Sound, SoundEntry, Target, Track};
    use mercs2_formats::hash::pandemic_hash_m2 as m2;

    const BANK: &str = "mod_auto";

    fn head() -> GroupHeadParams {
        GroupHeadParams {
            unknown_10: 1.0,
            unknown_14: 0,
            min_distance: 10.0,
            max_distance: 100.0,
            unknown_20: 1.0,
            distance_exponent: 1.0,
            doppler_scale: 1.0,
        }
    }

    fn multi(tracks: Vec<Track>, events: Vec<Automation>, gain: f32) -> MultiTrackCue {
        let bank = m2(BANK);
        let tracks = tracks
            .into_iter()
            .map(|mut t| {
                for s in &mut t.sounds {
                    for e in &mut s.entries {
                        e.soundbank = bank;
                    }
                }
                t
            })
            .collect();
        let _ = gain;
        MultiTrackCue {
            byte_10: 0,
            sound_slots: 1,
            unknown_18: 1.0,
            unknown_1c: -1.0,
            unknown_20: -1.0,
            unknown_24: 0.0,
            events,
            curves: vec![],
            tracks,
            params: vec![],
        }
    }

    /// A bank `mod_auto`: wave 0 is `frames` mono samples at 22,050 Hz; group 0 plays it (base volume
    /// 0.5, base pitch 2.0), group 1 plays it from a multi-wave group whose `+0x2C` loop count is 3.
    /// Each `(name, gain, body)` is a cue.
    fn engine(cues: Vec<(&str, f32, CueBodySpec)>, frames: usize, channels: usize) -> AudioEngine {
        engine_with(cues, frames, channels, head())
    }

    /// [`engine`] with both groups given `group_head`.
    fn engine_with(
        cues: Vec<(&str, f32, CueBodySpec)>,
        frames: usize,
        channels: usize,
        group_head: GroupHeadParams,
    ) -> AudioEngine {
        let enc = encoded_bank(cues, frames, group_head);
        let mut eng = AudioEngine::new(MixerConfig { sample_rate: 44100, channels });
        eng.set_rng_seed(7);
        eng.set_sounddb(SoundDb::parse(&enc.sounddb).unwrap());
        eng.load_soundbank(&enc.soundbank).unwrap();
        eng.load_wavebank(&enc.wavebank).unwrap();
        eng
    }

    /// The encoded `mod_auto` bank holding `cues`, its waves `frames` long, both groups given `group_head`.
    fn encoded_bank(cues: Vec<(&str, f32, CueBodySpec)>, frames: usize, group_head: GroupHeadParams) -> EncodedBank {
        let spec = TablesSpec {
            name: BANK.into(),
            hash: m2(BANK),
            waves: vec![WaveSpec { clip_hash: 1, pcm: Pcm16 { channels: 1, sample_rate: 22050, samples: vec![1000; frames] } }],
            groups: vec![
                GroupSpec {
                    sound_id: 1,
                    category: "sfx".into(),
                    head: group_head,
                    form: GroupFormSpec::Single { wave: 0, gain: 0.5, unknown_30: 2.0, weight: 1.0 },
                },
                GroupSpec {
                    sound_id: 2,
                    category: "sfx".into(),
                    head: group_head,
                    form: GroupFormSpec::Multi {
                        params: MultiGroupParams {
                            byte_2c: 3,
                            selection: 0,
                            byte_2f: 0,
                            unknown_30: 0.0,
                            unknown_34: 0.0,
                            unknown_3c: 0.0,
                            unknown_40: 0.0,
                            word_48: 0,
                            floats_4c: [0.0, 1.0, 1.0, 0.0, 0.0, 0.0],
                            unknown_64: 0.0,
                        },
                        waves: vec![(0, 1.0)],
                    },
                },
            ],
            cues: cues
                .into_iter()
                .map(|(name, gain, body)| CueDef { name: name.into(), guid: m2(name), byte_06: 0, gain, body })
                .collect(),
        };
        build_general(&spec).unwrap().to_bytes().unwrap()
    }

    /// `mod_auto` as the host's archives hold it, served through the bank requests: its sound bank and its wave
    /// bank are each a bank slot, so their tables are the ones `serve_bank_requests` installs and releases.
    fn served_engine(cues: Vec<(&str, f32, CueBodySpec)>, frames: usize) -> (AudioEngine, EncodedBank) {
        let enc = encoded_bank(cues, frames, head());
        let mut eng = AudioEngine::new(MixerConfig { sample_rate: 44100, channels: 2 });
        eng.set_rng_seed(7);
        assert!(eng.load_sound_bank(BANK, None));
        assert!(eng.load_wave_bank(BANK, None));
        serve(&mut eng, &enc);
        (eng, enc)
    }

    /// Answer the bank requests of `mod_auto` from the archives that hold `enc`.
    fn serve(eng: &mut AudioEngine, enc: &EncodedBank) {
        use crate::sounddb::ASSET_TYPE_SOUNDDB;
        use mercs2_formats::types::{TYPE_HASH_SOUNDBANK, TYPE_HASH_WAVEBANK};
        eng.serve_bank_requests(|ty, hash| {
            Ok(match (ty, hash == m2(BANK)) {
                (TYPE_HASH_SOUNDBANK, true) => Some(enc.soundbank.clone()),
                (ASSET_TYPE_SOUNDDB, true) => Some(enc.sounddb.clone()),
                (TYPE_HASH_WAVEBANK, true) => Some(enc.wavebank.clone()),
                _ => None,
            })
        })
        .unwrap();
    }

    /// A bank released under a playing cue (`FUN_00602430` → `FUN_00602880` drop the slot's tables): the cue's
    /// first sound plays on, and the sound that starts after the release finishes without playing, logged by
    /// name, with the engine going on. The old code panicked at the wave lookup of that second sound.
    #[test]
    fn a_bank_released_under_a_playing_cue_leaves_its_later_sound_unplayed() {
        let cue = m2("mod_auto_cue");
        let body = CueBodySpec::MultiTrack(multi(vec![track(vec![], vec![sound(0.0, 0), sound(0.5, 0)])], vec![], 1.0));
        let (mut eng, enc) = served_engine(vec![("mod_auto_cue", 1.0, body)], LONG);
        let h = eng.cue_sound(cue, None).expect("the cue starts while its bank is resident");
        run(&mut eng, 2, 0.1);
        assert!(eng.cue_instances(h)[0].voice.is_some(), "the first sound plays");
        assert!(eng.unload_bank(BANK, BankKind::Sound, None));
        assert!(eng.unload_bank(BANK, BankKind::Wave, None));
        serve(&mut eng, &enc);
        assert!(!eng.bank_is_loaded(BANK));
        run(&mut eng, 10, 0.1);
        let unplayed = eng.unplayed();
        assert!(unplayed.iter().any(|e| e.cue == cue && e.reason.contains("is not resident")), "{unplayed:?}");
    }

    /// Normal unloading still frees banks: a bank wanted and released as its gun comes and goes leaves no slot,
    /// no wave and no table behind, round after round.
    #[test]
    fn released_banks_are_freed_as_guns_come_and_go() {
        let body = CueBodySpec::MultiTrack(multi(vec![track(vec![], vec![sound(0.0, 0)])], vec![], 1.0));
        let (mut eng, enc) = served_engine(vec![("mod_auto_cue", 1.0, body)], SHORT);
        assert!(eng.unload_bank(BANK, BankKind::Sound, None));
        assert!(eng.unload_bank(BANK, BankKind::Wave, None));
        serve(&mut eng, &enc);
        for round in 0..5 {
            assert!(eng.load_sound_bank(BANK, None), "round {round}");
            assert!(eng.load_wave_bank(BANK, None), "round {round}");
            serve(&mut eng, &enc);
            assert!(eng.bank_is_loaded(BANK), "round {round}");
            assert!(eng.unload_bank(BANK, BankKind::Sound, None), "round {round}");
            assert!(eng.unload_bank(BANK, BankKind::Wave, None), "round {round}");
            serve(&mut eng, &enc);
            assert!(!eng.bank_is_loaded(BANK), "round {round}");
            assert_eq!(eng.resident_wave_count(), 0, "round {round}");
        }
        assert_eq!(eng.banks.slot_count(), 0);
    }

    fn sound(start_s: f32, group_index: u16) -> Sound {
        Sound {
            slot: 0,
            byte_01: 2,
            byte_02: 2,
            selection: 1,
            start_s,
            entries: vec![SoundEntry { soundbank: 0, group_index, unknown_06: 0, weight: 1.0 }],
        }
    }

    fn track(automation: Vec<Automation>, sounds: Vec<Sound>) -> Track {
        Track { byte_00: 0, unknown_04: -1.0, unknown_08: -1.0, automation, sounds }
    }

    fn one_cue(tracks: Vec<Track>, events: Vec<Automation>, gain: f32, frames: usize) -> (AudioEngine, u32) {
        let body = CueBodySpec::MultiTrack(multi(tracks, events, gain));
        (engine(vec![("mod_auto_cue", gain, body)], frames, 2), m2("mod_auto_cue"))
    }

    const LONG: usize = 22050 * 4;
    const SHORT: usize = 1100; // 0.05 s

    fn ramp(target: Target, from: f32, to: f32) -> Automation {
        Automation::Ramp { target, start_s: 0.0, mode: 0, unknown_0c: 0, duration_s: 1.0, from, to }
    }

    /// Run `n` frames of `dt`, rendering after each so finished waves end their voices.
    fn run(eng: &mut AudioEngine, n: usize, dt: f32) {
        for _ in 0..n {
            eng.tick(dt);
            eng.render((44100.0 * dt) as usize);
        }
    }

    /// An object's parameters drive the curves of the cues already playing on it: 0.0 until one is given, clamped to
    /// `[0, 1]`, and a value past a curve's last point leaves the one before. Another object's cue is not touched.
    #[test]
    fn an_objects_parameters_reach_its_playing_cues() {
        use crate::multitrack::CurveKind;
        let (rpm, load) = (m2("rpm"), m2("load"));
        let curve = |param, last: f32| Automation::Curve { kind: CurveKind::Pitch, unknown_04: 0, param, points: vec![(0.0, 0.0), (last, 12.0)] };
        let mut m = multi(vec![track(vec![curve(rpm, 1.0), curve(load, 0.5)], vec![sound(0.0, 0)])], vec![], 1.0);
        m.params = vec![rpm, load];
        let mut eng = engine(vec![("mod_auto_cue", 1.0, CueBodySpec::MultiTrack(m))], LONG, 2);
        for object in [7, 8] {
            eng.cue_sound_on_object(object, None, m2("mod_auto_cue")).unwrap();
        }
        let pitches = |eng: &mut AudioEngine, params: &[(u32, f32)]| {
            eng.set_object_params(7, params);
            run(eng, 1, 0.05);
            [0, 1].map(|i| eng.playbacks[i].tracks[0].last.pitch)
        };
        assert_eq!(pitches(&mut eng, &[]), [0.0, 0.0]);
        assert_eq!(pitches(&mut eng, &[(rpm, 0.5), (m2("not_a_parameter"), 1.0)]), [6.0, 0.0]);
        assert_eq!(pitches(&mut eng, &[(rpm, 3.0)]), [12.0, 0.0], "clamped to 1");
        assert_eq!(pitches(&mut eng, &[(rpm, 0.0), (load, 0.25)]), [6.0, 0.0]);
        assert!(eng.unplayed().is_empty());
        assert_eq!(pitches(&mut eng, &[(load, 0.75)]), [6.0, 0.0], "past the curve: the last value stays");
        assert_eq!(eng.unplayed().len(), 1);
    }

    /// A track volume fade and pitch ramp reach the voice: gain = base volume (group +0x2C) × ramp ×
    /// clamp01(cue gain); rate = pitched_rate(clip rate, base pitch (+0x30) + ramp).
    #[test]
    fn track_automation_drives_the_voice() {
        let tr = track(vec![ramp(Target::Volume, 1.0, 0.0), ramp(Target::Pitch, 0.0, 12.0)], vec![sound(0.0, 0)]);
        let (mut eng, cue) = one_cue(vec![tr], vec![], 0.8, LONG);
        let h = eng.cue_sound(cue, None).unwrap();
        for _ in 0..5 {
            eng.tick(0.1);
        }
        let t = 0.1f32 + 0.1 + 0.1 + 0.1 + 0.1;
        let voice = eng.cue_instances(h)[0].voice.unwrap();
        let ramp_v = (0.0f32 - 1.0) / ((1.0 + 0.0) - 0.0) * (t - 0.0) + 1.0;
        assert_eq!(eng.pool.get(voice).unwrap().gain, 0.5 * (ramp_v * 0.8f32.min(1.0)));
        let ramp_p = (12.0f32 - 0.0) / ((1.0 + 0.0) - 0.0) * (t - 0.0);
        let rate = pitched_rate(22050, 2.0 + ((ramp_p + 0.0) + 0.0));
        assert_eq!(eng.mixer.source_rate(voice).unwrap(), Some(rate));
    }

    /// The cue's event table acts one frame late, through the clamped cue volume.
    #[test]
    fn cue_events_lag_a_frame() {
        let (mut eng, cue) = one_cue(vec![track(vec![], vec![sound(0.0, 0)])], vec![ramp(Target::Volume, 0.5, 0.5)], 1.0, LONG);
        let h = eng.cue_sound(cue, None).unwrap();
        eng.tick(0.1);
        let voice = eng.cue_instances(h)[0].voice.unwrap();
        assert_eq!(eng.pool.get(voice).unwrap().gain, 0.5 * 1.0, "frame 1 still uses the start value");
        eng.tick(0.1);
        assert_eq!(eng.pool.get(voice).unwrap().gain, 0.5 * 0.5, "frame 2 sees frame 1's event");
    }

    /// With no output device the pump still mixes, into the discarding sink: a cue's wave is consumed at
    /// the frame rate and the cue ends. The same ticks without the pump leave it playing.
    #[test]
    fn the_pump_plays_a_cue_out_with_no_device() {
        let play = |pumped: bool| {
            let (mut eng, cue) = one_cue(vec![track(vec![], vec![sound(0.0, 0)])], vec![], 1.0, SHORT);
            assert!(!eng.has_device());
            let h = eng.cue_sound(cue, None).unwrap();
            eng.tick(1.0 / 60.0);
            assert_eq!(eng.cue_voices(h).len(), 1, "the wave has its voice on the first frame");
            for _ in 0..12 {
                if pumped {
                    eng.pump(1.0 / 60.0);
                }
                eng.tick(1.0 / 60.0);
            }
            eng.cue_is_playing(h)
        };
        assert!(!play(true), "0.2 s of pumped frames outlast a 0.05 s wave");
        assert!(play(false), "nothing consumes the wave without the pump");
    }

    /// Every start that ends in silence is recorded once per reason: a cue the database lacks (2D and on
    /// an object), and a VO line the line in progress outranks. A cue that plays is not.
    #[test]
    fn a_sound_that_does_not_play_is_recorded() {
        let (mut eng, cue) = one_cue(vec![track(vec![], vec![sound(0.0, 0)])], vec![], 1.0, LONG);
        eng.cue_sound(cue, None).unwrap();
        eng.tick(0.1);
        assert_eq!(eng.unplayed(), []);

        let missing = eng.cue_hash("mod_missing");
        assert_eq!(eng.cue_sound(missing, None), Err(CueError::Unknown(missing)));
        assert_eq!(eng.cue_sound_on_object(0, None, missing), Err(CueError::Unknown(missing)));
        assert_eq!(eng.cue_sound_on_object(7, None, missing), Err(CueError::Unknown(missing)));
        let entry = |cue, name: Option<&str>, reason: String, count| Unplayed { cue, name: name.map(String::from), reason, count };
        let unknown = entry(missing, Some("mod_missing"), CueError::Unknown(missing).to_string(), 3);
        assert_eq!(eng.unplayed(), [unknown.clone()]);

        assert!(matches!(eng.vo_cue(1, cue, VoPriority::CINEMATIC, true, false), VoCue::Accepted { .. }));
        assert!(matches!(eng.vo_cue(2, cue, VoPriority::SCRIPTED_FREEPLAY, true, false), VoCue::Rejected));
        let outranked = entry(cue, None, "VO: the line in progress outranks it".into(), 1);
        let recorded = eng.unplayed();
        assert_eq!(recorded.len(), 2);
        assert!(recorded.contains(&unknown) && recorded.contains(&outranked));
    }

    /// A track loop re-fires its sounds from the loop start — except sound 0 when sound 1 also starts
    /// at or after the loop start (`FUN_00840230`) — and stops once its count runs out.
    #[test]
    fn a_track_loop_refires_from_the_loop_start() {
        let mut tr = track(vec![], vec![sound(0.0, 0), sound(0.05, 0)]);
        tr.byte_00 = 1;
        tr.unknown_04 = 0.0;
        tr.unknown_08 = 0.2;
        let (mut eng, cue) = one_cue(vec![tr], vec![], 1.0, LONG);
        let h = eng.cue_sound(cue, None).unwrap();
        eng.tick(0.1); // t 0.1: sounds 0 and 1 fire
        assert_eq!(eng.cue_instances(h).len(), 2);
        eng.tick(0.1); // t 0.2 reaches the loop end: rewind to sound 1, time 0.0
        assert_eq!(eng.cue_instances(h).len(), 2, "time 0.0: sound 1 (start 0.05) not yet");
        eng.tick(0.1); // t 0.1: sound 1 again; sound 0 is skipped
        assert_eq!(eng.cue_instances(h).len(), 3);
        eng.tick(0.1);
        eng.tick(0.1); // t 0.3: the count is spent, no second loop
        assert_eq!(eng.cue_instances(h).len(), 3);
    }

    /// A cue loop restarts every track's sounds against the cue's loop points.
    #[test]
    fn a_cue_loop_restarts_its_tracks() {
        let mut m = multi(vec![track(vec![], vec![sound(0.0, 0)])], vec![], 1.0);
        m.byte_10 = 1;
        m.unknown_1c = 0.0;
        m.unknown_20 = 0.2;
        let mut eng = engine(vec![("mod_auto_cue", 1.0, CueBodySpec::MultiTrack(m))], LONG, 2);
        let h = eng.cue_sound(m2("mod_auto_cue"), None).unwrap();
        eng.tick(0.1);
        assert_eq!(eng.cue_instances(h).len(), 1);
        eng.tick(0.1); // cue time reaches 0.2: the track's sounds rewind to 0 and fire again
        assert_eq!(eng.cue_instances(h).len(), 2);
        eng.tick(0.1);
        eng.tick(0.1);
        assert_eq!(eng.cue_instances(h).len(), 2, "one loop only");
    }

    /// A kind-7 record starts its child cue when the track's sounds are done, the track waits for it,
    /// and the cue is done when the child is.
    #[test]
    fn a_track_starts_its_child_cue_when_it_finishes() {
        let child = Automation::Kind7 { start_bits: 0, cue: m2("mod_child") };
        let parent = multi(vec![track(vec![child], vec![sound(0.0, 0)])], vec![], 1.0);
        let mut eng = engine(
            vec![
                ("mod_parent", 1.0, CueBodySpec::MultiTrack(parent)),
                ("mod_child", 1.0, CueBodySpec::SingleTrack { group: 0, unknown_16: 0 }),
            ],
            SHORT,
            2,
        );
        let h = eng.cue_sound(m2("mod_parent"), None).unwrap();
        run(&mut eng, 1, 0.02);
        assert!(eng.cue_children(h).is_empty());
        let mut started = None;
        for _ in 0..40 {
            run(&mut eng, 1, 0.02);
            if let Some(&c) = eng.cue_children(h).first() {
                started = Some(c);
                break;
            }
        }
        let c = started.expect("the child starts once the parent's sound has finished");
        assert!(eng.cue_is_playing(h), "the parent waits for its child");
        for _ in 0..40 {
            run(&mut eng, 1, 0.02);
        }
        assert!(!eng.cue_is_playing(c));
        assert!(!eng.cue_is_playing(h), "done once its child is");
    }

    /// A child cue plays through its parent's emitter (`FUN_0082e930` hands `FUN_0082e960` the
    /// parent's `+0x118` / `+0xC8`), not one of its own: its positional instances name the parent's.
    #[test]
    fn a_child_cue_plays_through_its_parents_emitter() {
        let mut h3d = head();
        h3d.unknown_14 = 1;
        let child = Automation::Kind7 { start_bits: 0, cue: m2("mod_child") };
        let parent = multi(vec![track(vec![child], vec![sound(0.0, 0)])], vec![], 1.0);
        let mut eng = engine_with(
            vec![
                ("mod_parent", 1.0, CueBodySpec::MultiTrack(parent)),
                ("mod_child", 1.0, CueBodySpec::SingleTrack { group: 0, unknown_16: 0 }),
            ],
            SHORT,
            2,
            h3d,
        );
        let h = eng.cue_sound(m2("mod_parent"), Some(Vec3::new(4.0, 0.0, 0.0))).unwrap();
        let mut started = None;
        for _ in 0..40 {
            run(&mut eng, 1, 0.02);
            if let Some(&c) = eng.cue_children(h).first() {
                started = Some(c);
                break;
            }
        }
        let c = started.expect("the child starts");
        run(&mut eng, 1, 0.02);
        let insts = eng.cue_instances(c);
        assert!(!insts.is_empty(), "the child has an instance");
        for i in insts {
            assert!(i.positional, "the child plays positionally at its parent's position");
            assert_eq!(i.emitter, h.0, "through its parent's emitter");
            assert_ne!(i.emitter, c.0);
        }
    }

    /// Stopping a cue starts the child cue of every track that has one (`FUN_00835720`).
    #[test]
    fn stopping_a_cue_starts_its_child() {
        let child = Automation::Kind7 { start_bits: 0, cue: m2("mod_tail") };
        let parent = multi(vec![track(vec![child], vec![sound(0.0, 0)])], vec![], 1.0);
        let mut eng = engine(
            vec![
                ("mod_loop", 1.0, CueBodySpec::MultiTrack(parent)),
                ("mod_tail", 1.0, CueBodySpec::SingleTrack { group: 0, unknown_16: 0 }),
            ],
            LONG,
            2,
        );
        let h = eng.cue_sound(m2("mod_loop"), None).unwrap();
        eng.tick(0.1);
        assert!(eng.cue_children(h).is_empty());
        eng.stop_sound(h);
        assert_eq!(eng.cue_children(h).len(), 1, "the tail cue starts on release");
    }

    /// A child the engine cannot start (not in the sound database) counts as finished.
    #[test]
    fn an_unknown_child_counts_as_finished() {
        let child = Automation::Kind7 { start_bits: 0, cue: 0x1234_5678 };
        let (mut eng, cue) = one_cue(vec![track(vec![child], vec![sound(0.0, 0)])], vec![], 1.0, SHORT);
        let h = eng.cue_sound(cue, None).unwrap();
        run(&mut eng, 20, 0.02);
        assert!(!eng.cue_is_playing(h));
    }

    /// A kind-4 record's output channels scale the voice's six engine outputs (left and right on a
    /// stereo device), and stay on the instance after the step that set them.
    #[test]
    fn kind4_channels_reach_left_and_right() {
        let mut words = [0u32; 17];
        words[11] = 0.5f32.to_bits(); // record channel 0 → output 0
        words[12] = 0.25f32.to_bits(); // record channel 1 → output 1
        for w in &mut words[13..17] {
            *w = 1.0f32.to_bits();
        }
        let (mut eng, cue) = one_cue(vec![track(vec![Automation::Kind4 { words }], vec![sound(0.0, 0)])], vec![], 1.0, LONG);
        let h = eng.cue_sound(cue, None).unwrap();
        eng.tick(0.1);
        eng.tick(0.1);
        assert_eq!(eng.cue_instances(h)[0].channels, [0.5, 0.25, 1.0, 1.0, 1.0, 1.0]);
        let pcm = eng.render(64);
        assert_eq!((pcm[0], pcm[1]), ((1000.0f32 * 0.5 * 0.5) as i16, (1000.0f32 * 0.5 * 0.25) as i16));
        let mut eng6 = engine(
            vec![("mod_auto_cue", 1.0, CueBodySpec::MultiTrack(multi(vec![track(vec![Automation::Kind4 { words }], vec![sound(0.0, 0)])], vec![], 1.0)))],
            LONG,
            6,
        );
        eng6.cue_sound(cue, None).unwrap();
        eng6.tick(0.1);
        eng6.tick(0.1);
        assert_eq!(&eng6.render(8)[..6], &[250, 125, 500, 500, 500, 500], "(1000 × trunc(0.5 × ch × 32768)) >> 15");
    }

    /// A group with loop count 3 plays its wave 4 times back to back (`FUN_00839e90`), and the
    /// instance lasts that long.
    #[test]
    fn a_looping_group_plays_its_wave_count_plus_one_times() {
        let (mut eng, cue) = one_cue(vec![track(vec![], vec![sound(0.0, 1)])], vec![], 1.0, SHORT);
        let h = eng.cue_sound(cue, None).unwrap();
        run(&mut eng, 1, 0.02);
        assert_eq!(eng.cue_instances(h)[0].loop_count, 3);
        run(&mut eng, 8, 0.02); // 0.18 s of a 0.05 s wave played 4 times
        assert_eq!(eng.cue_instances(h).len(), 1, "still playing inside 0.2 s");
        run(&mut eng, 8, 0.02);
        assert!(eng.cue_instances(h).is_empty(), "done after four plays");
    }

    fn filter_cue(curves: usize) -> MultiTrackCue {
        let mut m = multi(
            vec![track(vec![], vec![sound(0.0, 0)])],
            vec![Automation::Kind9 { start_bits: 0, curve_a: 0, curve_b: u32::MAX }],
            1.0,
        );
        m.curves = (0..curves)
            .map(|_| Automation::Curve {
                kind: crate::multitrack::CurveKind::Cue,
                unknown_04: 0,
                param: 0xD913_464B,
                points: vec![(0.0, 0.4), (1.0, 0.4)],
            })
            .collect();
        m
    }

    /// A cue whose first event is kind 9 gives its waves the filter, and every update hands the filter
    /// the kind-9 outputs (curve 0 at the global parameter's −1.0 → 0.4; the second output keeps 1.0).
    #[test]
    fn a_kind9_cue_filters_its_waves() {
        let mut eng = engine(vec![("mod_filtered", 1.0, CueBodySpec::MultiTrack(filter_cue(1)))], LONG, 2);
        let h = eng.cue_sound(m2("mod_filtered"), None).expect("kind 9 plays");
        eng.tick(0.02);
        let voice = eng.cue_instances(h)[0].voice.unwrap();
        let mut want = crate::filter::Biquad::new();
        want.set_param(0, 0.4);
        want.set_param(1, 1.0);
        assert_eq!(eng.mixer.filter(voice).map(|f| f.params()), Some(want.params()));
    }

    /// More curves than events would make FUN_00839db0 read past the event table; a refused child
    /// refuses its parent.
    #[test]
    fn a_filter_scan_past_the_events_is_refused() {
        let mut eng = engine(vec![("mod_scan", 1.0, CueBodySpec::MultiTrack(filter_cue(2)))], LONG, 2);
        assert_eq!(eng.cue_sound(m2("mod_scan"), None), Err(CueError::FilterScan { events: 1, curves: 2 }));
        let child = Automation::Kind7 { start_bits: 0, cue: m2("mod_bad") };
        let mut eng = engine(
            vec![
                ("mod_good", 1.0, CueBodySpec::MultiTrack(multi(vec![track(vec![child], vec![sound(0.0, 0)])], vec![], 1.0))),
                ("mod_bad", 1.0, CueBodySpec::MultiTrack(filter_cue(2))),
            ],
            LONG,
            2,
        );
        assert!(matches!(eng.cue_sound(m2("mod_good"), None), Err(CueError::Child { .. })), "a refused child refuses its parent");
    }

    /// A group whose `+0x14` byte is set plays through its cue's emitter: its wave takes the group's
    /// 3D parameters, and the mix gives it the distance volume of FUN_0083d3a0 at the emitter's
    /// distance to listener 0 — full to `+0x18`, silent from `+0x1C`, `1 − t^exponent` between. Without
    /// a position the same group plays 2D, at full volume.
    #[test]
    fn a_positional_group_takes_its_distance_volume() {
        let mut h = head();
        h.unknown_14 = 1;
        h.distance_exponent = 2.0;
        let body = || CueBodySpec::MultiTrack(multi(vec![track(vec![], vec![sound(0.0, 0)])], vec![], 1.0));
        let volume_at = |pos: Option<Vec3>| {
            let mut eng = engine_with(vec![("mod_3d", 1.0, body())], LONG, 6, h);
            let cue = eng.cue_sound(m2("mod_3d"), pos).unwrap();
            run(&mut eng, 2, 0.02);
            let voice = eng.cue_instances(cue).first().and_then(|i| i.voice).filter(|&v| eng.pool.holds_wave(v));
            voice.and_then(|v| eng.mixer.distance_volume(v))
        };
        assert_eq!(volume_at(Some(Vec3::new(5.0, 0.0, 0.0))), Some(1.0), "inside the minimum");
        let t = (40.0f32 - 10.0) / (100.0 - 10.0);
        assert_eq!(volume_at(Some(Vec3::new(0.0, 0.0, 40.0))), Some(1.0 - f64::from(t).powf(2.0) as f32));
        assert_eq!(volume_at(Some(Vec3::new(150.0, 0.0, 0.0))), None, "past the maximum: no wave is created");
        assert_eq!(volume_at(None), Some(1.0), "2D without a position");
    }

    fn positional_engine() -> AudioEngine {
        let mut h = head();
        h.unknown_14 = 1;
        let body = CueBodySpec::MultiTrack(multi(vec![track(vec![], vec![sound(0.0, 0)])], vec![], 1.0));
        let mut eng = engine_with(vec![("mod_3d", 1.0, body)], LONG, 6, h);
        eng.set_listener(0, Listener { active: true, ..Listener::default() });
        eng
    }

    /// A cue on an object moving along +Z towards listener 0: each frame its emitter follows the
    /// object (FUN_006036C0) with the finite-difference velocity, and the source's Doppler factor
    /// (FUN_0083ADE0), scaled by the group's `+0x28` and clamped (FUN_0083B120, FUN_00839AE0), raises
    /// the frequency the kernel steps at (FUN_0083E170). A receding object lowers it; one at rest
    /// moves only by its jitter.
    #[test]
    fn a_moving_object_emitter_shifts_the_doppler_scaled_frequency() {
        let dt = 0.05f32;
        let run_at = |speed: f32| -> (u32, u32, Holder) {
            let mut eng = positional_engine();
            let mut rng = Lcg::game();
            let mut pos = Vec3::new(0.0, 0.0, 50.0);
            let cue = eng.cue_sound_on_object(42, Some(pos), m2("mod_3d")).unwrap();
            for _ in 0..4 {
                pos.z -= speed * dt;
                eng.update_object_emitters(dt, &mut rng, |o| (o == 42).then_some(pos));
                eng.tick(dt);
                eng.render((44100.0 * dt) as usize);
            }
            let v = eng.cue_instances(cue)[0].voice.expect("a voice");
            let em = eng.emitter(eng.object_emitter(42).expect("the record lives")).unwrap();
            let freq = eng.mixer.source_rate(v).unwrap().expect("a PCM source");
            (freq, eng.mixer.mixing_rate(v).unwrap().unwrap(), em)
        };
        let listener = Listener { active: true, ..Listener::default() };
        let mut rates = Vec::new();
        for speed in [20.0f32, 0.0, -20.0] {
            let (freq, rate, em) = run_at(speed);
            assert!((em.velocity.z + speed).abs() < 0.05, "speed {speed}: velocity {:?}", em.velocity);
            let d = crate::spatial::source_doppler(em.position, em.velocity, &listener);
            let wd = crate::spatial::wave_doppler(d, 1.0);
            assert_eq!(rate, (f64::from(freq as f32) * f64::from(wd)).trunc() as u32, "speed {speed}");
            rates.push(rate);
        }
        assert!(rates[0] > rates[1] && rates[1] > rates[2], "closing > at rest > receding: {rates:?}");
    }

    /// The jitter comes from the game's global random state: every frame each object record takes
    /// four draws — however many cues it holds — and nothing else draws from it.
    #[test]
    fn object_emitters_draw_four_per_record_from_the_global_state() {
        let mut eng = positional_engine();
        let mut rng = Lcg::game();
        let (a, b) = (Vec3::new(5.0, 0.0, 0.0), Vec3::new(0.0, 0.0, 7.0));
        eng.cue_sound_on_object(1, Some(a), m2("mod_3d")).unwrap();
        eng.cue_sound_on_object(1, Some(a), m2("mod_3d")).unwrap();
        eng.cue_sound_on_object(2, Some(b), m2("mod_3d")).unwrap();
        let mut reference = Lcg::game();
        for _ in 0..3 {
            eng.update_object_emitters(1.0 / 60.0, &mut rng, |o| match o {
                1 => Some(a),
                2 => Some(b),
                _ => None,
            });
            for _ in 0..8 {
                reference.next_unit();
            }
            assert_eq!(rng, reference, "two records, four draws each");
            eng.tick(1.0 / 60.0);
        }
        // An object without a position is not updated and draws nothing.
        eng.update_object_emitters(1.0 / 60.0, &mut rng, |o| (o == 2).then_some(b));
        for _ in 0..4 {
            reference.next_unit();
        }
        assert_eq!(rng, reference);
    }

    /// Cues on one object share its emitter, which starts at the object's position at rest; the
    /// record goes once its cues have finished.
    #[test]
    fn cues_on_one_object_share_its_emitter() {
        let mut eng = positional_engine();
        let p = Vec3::new(3.0, 1.0, 2.0);
        let c1 = eng.cue_sound_on_object(7, Some(p), m2("mod_3d")).unwrap();
        let c2 = eng.cue_sound_on_object(7, Some(Vec3::ZERO), m2("mod_3d")).unwrap();
        let e = eng.object_emitter(7).unwrap();
        assert_eq!(eng.cue_emitter(c1), Some(e));
        assert_eq!(eng.cue_emitter(c2), Some(e));
        assert_eq!(eng.emitter(e), Some(Holder { position: p, velocity: Vec3::ZERO }), "made by the first cue");
        eng.stop_and_flush_all_sounds();
        assert!(eng.emitter(e).is_some(), "the record keeps its emitter until its next update");
        let mut rng = Lcg::game();
        eng.update_object_emitters(0.1, &mut rng, |_| Some(p));
        assert_eq!(eng.object_emitter(7), None);
        assert_eq!(eng.emitter(e), None);
    }

    /// A commanded start that wants a report lists it at once (status 2, or 0 when refused) and its end (status 1) at
    /// the emitter update that drops the cue; the list is emptied by the post. A command with no report lists nothing.
    #[test]
    fn a_commanded_cue_reports_its_start_and_its_end() {
        #[derive(Default)]
        struct Posted(Vec<CueReport>);
        impl SoundQueues for Posted {
            fn post(&mut self, _: EngineEvent) {}
            fn take_command(&mut self, _: u32) -> Result<Option<EngineEvent>, String> {
                Ok(None)
            }
            fn post_report(&mut self, report: CueReport) {
                self.0.push(report);
            }
            fn take_report(&mut self, _: u32) -> Result<Option<CueReport>, String> {
                Ok(None)
            }
        }
        let mut eng = positional_engine();
        let p = Vec3::new(3.0, 1.0, 2.0);
        let gate = CommandGate { bytes: [0; 16], keep: 4 };
        let start = EngineEvent { kind: 0, key: 7, category: 2, param: 0, value: -1.0, cue: m2("mod_3d"), flag: 1 };
        let mut queues = Posted::default();
        eng.perform_command(&start, &gate, Some(p)).unwrap();
        eng.perform_command(&EngineEvent { cue: 0x1234, ..start }, &gate, Some(p)).unwrap();
        eng.perform_command(&EngineEvent { flag: 0, ..start }, &gate, Some(p)).unwrap();
        eng.post_cue_reports(&mut queues);
        let handle = queues.0[0].handle;
        assert_eq!(queues.0, [CueReport::of_start(7, start.cue, 2, Some(handle)), CueReport::of_start(7, 0x1234, 2, None)]);
        assert!(eng.cue_is_playing(CueHandle(handle)));

        eng.stop_and_flush_all_sounds();
        eng.update_object_emitters(0.1, &mut Lcg::game(), |_| Some(p));
        queues.0.clear();
        eng.post_cue_reports(&mut queues);
        assert_eq!(queues.0, [CueReport::of_end(7, start.cue, 2, handle)]);
        eng.post_cue_reports(&mut queues);
        assert_eq!(queues.0.len(), 1, "the list was emptied");
    }

    /// A command of kind 2 holds the object's cues of its hash and a second one resumes them; kind 4 stops the cues
    /// that loop for ever and leaves the others.
    #[test]
    fn commanded_kinds_hold_resume_and_stop_the_endless() {
        let mut looping = track(vec![], vec![sound(0.0, 0)]);
        looping.byte_00 = 0xFF;
        looping.unknown_04 = 0.0;
        looping.unknown_08 = 0.2;
        let once = multi(vec![track(vec![], vec![sound(0.0, 0)])], vec![], 1.0);
        let mut eng = engine(
            vec![
                ("mod_track_forever", 1.0, CueBodySpec::MultiTrack(multi(vec![looping], vec![], 1.0))),
                ("mod_once", 1.0, CueBodySpec::MultiTrack(once)),
            ],
            LONG,
            2,
        );
        let gate = CommandGate { bytes: [0; 16], keep: 4 };
        let command = |kind, cue| EngineEvent { kind, key: 5, category: 2, param: 0, value: -1.0, cue, flag: 0 };
        let p = Some(Vec3::new(1.0, 0.0, 1.0));
        let forever = eng.cue_sound_on_object(5, p, m2("mod_track_forever")).unwrap();
        let finite = eng.cue_sound_on_object(5, p, m2("mod_once")).unwrap();
        let held = |eng: &AudioEngine, h: CueHandle| eng.playbacks.iter().find(|pb| pb.handle == h).map(|pb| pb.control.paused);

        eng.perform_command(&command(2, m2("mod_once")), &gate, p).unwrap();
        assert_eq!((held(&eng, forever), held(&eng, finite)), (Some(false), Some(true)));
        eng.perform_command(&command(2, m2("mod_once")), &gate, p).unwrap();
        assert_eq!(held(&eng, finite), Some(false));

        let playing = |eng: &AudioEngine, h: CueHandle| eng.playbacks.iter().any(|pb| pb.handle == h && pb.state == RunState::Playing);
        eng.perform_command(&command(4, 0), &gate, p).unwrap();
        assert!(!playing(&eng, forever) && playing(&eng, finite));
    }

    /// The game's pause holds the object cues playing at the change and resumes only those; a cue started while it stands
    /// plays (`0x607C00` → `0x6BF210`).
    #[test]
    fn the_game_pause_holds_the_object_cues_playing_at_the_change() {
        let mut eng = positional_engine();
        let p = Vec3::new(3.0, 1.0, 2.0);
        let before = eng.cue_sound_on_object(7, Some(p), m2("mod_3d")).unwrap();
        let held = |eng: &AudioEngine, h: CueHandle| eng.playbacks.iter().find(|pb| pb.handle == h).map(|pb| pb.control.paused);
        eng.set_game_pause(true);
        assert_eq!(held(&eng, before), Some(true));
        let during = eng.cue_sound_on_object(8, Some(p), m2("mod_3d")).unwrap();
        eng.set_game_pause(true);
        assert_eq!(held(&eng, during), Some(false), "only the change holds");
        eng.set_game_pause(false);
        assert_eq!((held(&eng, before), held(&eng, during), eng.game_paused()), (Some(false), Some(false), false));
    }

    /// A multi-track and a single-track cue on one engine, the two paths of the cue update (`0x00835060`).
    fn music_cue_engine() -> (AudioEngine, [u32; 2]) {
        let multi_body = CueBodySpec::MultiTrack(multi(vec![track(vec![], vec![sound(0.0, 0)])], vec![], 1.0));
        let single_body = CueBodySpec::SingleTrack { group: 0, unknown_16: 0 };
        let eng = engine(vec![("mod_music", 1.0, multi_body), ("mod_one", 1.0, single_body)], LONG, 2);
        (eng, [m2("mod_music"), m2("mod_one")])
    }

    /// The states of the voices a cue owns.
    fn voice_states(eng: &AudioEngine, h: CueHandle) -> Vec<crate::voice::InstanceState> {
        eng.cue_voices(h).iter().map(|v| eng.pool.get(*v).expect("an owned voice").state).collect()
    }

    /// A cue made held (`+0x164` = 0) stays unstarted through a pause and resume (`0x00835680` writes `+0x15E` bit 0
    /// alone), and starts on its release (`0x008354E0`).
    #[test]
    fn a_held_cue_stays_unstarted_through_pause_and_resume() {
        let (mut eng, cues) = music_cue_engine();
        for cue in cues {
            let h = MusicCues::start_held(&mut eng, cue).unwrap();
            run(&mut eng, 1, 0.05);
            assert!(eng.cue_voices(h).is_empty(), "made, not released");
            MusicCues::set_paused(&mut eng, h, true);
            run(&mut eng, 1, 0.05);
            MusicCues::set_paused(&mut eng, h, false);
            run(&mut eng, 2, 0.05);
            assert!(eng.cue_voices(h).is_empty(), "cue 0x{cue:08X} started on the resume");
            assert!(eng.cue_is_playing(h));
            MusicCues::release(&mut eng, h);
            run(&mut eng, 1, 0.05);
            assert_eq!(eng.cue_voices(h).len(), 1, "cue 0x{cue:08X} starts on its release");
        }
    }

    /// A release while the cue is paused starts nothing until the resume: the release writes `+0x164`, the cue update
    /// skips the cue while `+0x15E` bit 0 is set.
    #[test]
    fn a_release_while_paused_starts_on_the_resume() {
        let (mut eng, cues) = music_cue_engine();
        for cue in cues {
            let h = MusicCues::start_held(&mut eng, cue).unwrap();
            MusicCues::set_paused(&mut eng, h, true);
            MusicCues::release(&mut eng, h);
            run(&mut eng, 3, 0.05);
            assert!(eng.cue_voices(h).is_empty(), "cue 0x{cue:08X} started while paused");
            MusicCues::set_paused(&mut eng, h, false);
            run(&mut eng, 1, 0.05);
            assert_eq!(eng.cue_voices(h).len(), 1, "cue 0x{cue:08X} starts on the resume");
        }
    }

    /// A playing cue's voice freezes on a pause and goes on at the resume; a sound timed inside the pause fires after it.
    #[test]
    fn a_paused_playing_cue_resumes() {
        use crate::voice::InstanceState::Paused;
        let (mut eng, id) = one_cue(vec![track(vec![], vec![sound(0.0, 0), sound(0.2, 0)])], vec![], 1.0, LONG);
        let h = eng.cue_sound(id, None).unwrap();
        // Three frames: the voice is past its start states and playing.
        run(&mut eng, 3, 0.05);
        MusicCues::set_paused(&mut eng, h, true);
        run(&mut eng, 10, 0.05);
        assert_eq!(voice_states(&eng, h), [Paused]);
        MusicCues::set_paused(&mut eng, h, false);
        assert_ne!(voice_states(&eng, h), [Paused]);
        run(&mut eng, 5, 0.05);
        assert_eq!(eng.cue_voices(h).len(), 2);
    }

    /// `pause_sound` holds the cue as `0x00835680` does: a later sound does not fire while it is paused.
    #[test]
    fn pause_sound_holds_the_cue() {
        let (mut eng, id) = one_cue(vec![track(vec![], vec![sound(0.0, 0), sound(0.2, 0)])], vec![], 1.0, LONG);
        let h = eng.cue_sound(id, None).unwrap();
        run(&mut eng, 1, 0.05);
        eng.pause_sound(h);
        run(&mut eng, 10, 0.05);
        assert_eq!(voice_states(&eng, h), [crate::voice::InstanceState::Paused]);
    }

    /// A stop (`0x00835720`) takes a cue out of the unstarted state (`+0x164` = 3): one never released ends without a
    /// voice, through the deck's stop or [`AudioEngine::stop_sound`].
    #[test]
    fn a_stopped_held_cue_ends_without_a_voice() {
        let (mut eng, cues) = music_cue_engine();
        for cue in cues {
            for deck_stop in [true, false] {
                let h = MusicCues::start_held(&mut eng, cue).unwrap();
                if deck_stop {
                    MusicCues::stop(&mut eng, h);
                } else {
                    eng.stop_sound(h);
                }
                for _ in 0..3 {
                    run(&mut eng, 1, 0.05);
                    assert!(eng.cue_voices(h).is_empty(), "cue 0x{cue:08X}");
                }
                assert!(!eng.cue_is_playing(h), "cue 0x{cue:08X}, deck stop {deck_stop}");
            }
        }
    }

    /// A stop does not end a pause (`0x00835720` leaves `+0x15E` bit 0): the cue update goes on skipping the stopped
    /// cue, so it does not reach done while paused. Its voice still fades out and frees its slot.
    #[test]
    fn a_stop_leaves_a_paused_cue_paused() {
        let (mut eng, cues) = music_cue_engine();
        for cue in cues {
            let h = eng.cue_sound(cue, None).unwrap();
            // Three frames: the voice is past its start states, so the pause takes it.
            run(&mut eng, 3, 0.05);
            MusicCues::set_paused(&mut eng, h, true);
            assert_eq!(voice_states(&eng, h), [crate::voice::InstanceState::Paused], "cue 0x{cue:08X}");
            MusicCues::stop(&mut eng, h);
            run(&mut eng, 30, 0.05);
            assert!(eng.cue_is_playing(h), "cue 0x{cue:08X} advanced while paused");
            assert!(eng.cue_voices(h).is_empty(), "cue 0x{cue:08X} keeps a voice");
            assert_eq!(eng.pool.active_count(), 0, "cue 0x{cue:08X} keeps a voice slot");
        }
    }

    /// A music change waiting for its exit marker, the decks paused and resumed (`0x006004D0`): the new track waits on,
    /// and at the marker it starts from its entry and its level rises.
    #[test]
    fn pausing_the_decks_does_not_start_the_waiting_track() {
        use crate::decks::{CueMarkers, Decks};
        let body = || CueBodySpec::MultiTrack(multi(vec![track(vec![], vec![sound(0.0, 0)])], vec![], 1.0));
        let mut eng = engine(vec![("mod_first", 1.0, body()), ("mod_next", 1.0, body())], LONG, 2);
        let mut decks = Decks::default();
        let first = CueMarkers { cue: m2("mod_first"), entries: vec![], exits: vec![0.0, 1.0] };
        let next = CueMarkers { cue: m2("mod_next"), entries: vec![0.5], exits: vec![] };
        decks.attach(MusicMarkers { cues: vec![first, next] });
        let mut rng = PalRng::new(1);
        decks.transition(m2("mod_first"), false, &mut eng, &mut rng).unwrap();
        run(&mut eng, 2, 0.05);
        decks.update(2.0, &mut eng);
        let new = decks.transition(m2("mod_next"), false, &mut eng, &mut rng).unwrap();
        let h = decks.decks()[new].handle.unwrap();
        decks.set_paused(true, &mut eng);
        run(&mut eng, 1, 0.05);
        decks.set_paused(false, &mut eng);
        for _ in 0..3 {
            decks.update(0.05, &mut eng);
            run(&mut eng, 1, 0.05);
        }
        assert_eq!(decks.decks()[new].state, crate::DeckState::Held);
        assert!(eng.cue_voices(h).is_empty(), "the waiting track started");
        // The leaving cue reaches its exit marker (1 s of its 4 s wave).
        for _ in 0..40 {
            if decks.decks()[new].state != crate::DeckState::Held {
                break;
            }
            decks.update(0.05, &mut eng);
            run(&mut eng, 1, 0.05);
        }
        assert_eq!(decks.decks()[new].state, crate::DeckState::FadingIn);
        let voices = eng.cue_voices(h);
        assert_eq!(voices.len(), 1, "the new track starts at the marker");
        let at = eng.mixer.position(voices[0]).expect("a playing wave");
        // One rendered frame in: a wave from its start would read at most 0.05 s plus its pitch. The seek is made at the
        // wave's own rate and read back at the pitched one, so the reading is not 0.55 exactly.
        assert!(at > 0.3, "the new track starts at its entry, not at {at} s");
        let control = |eng: &AudioEngine| eng.playbacks.iter().find(|pb| pb.handle == h).expect("the cue").control;
        let before = control(&eng);
        assert_eq!(before.start_s, 0.5);
        decks.update(0.1, &mut eng);
        let after = control(&eng).level;
        assert!(before.level < after && after < 1.0, "fading in: {} then {after}", before.level);
    }

    /// An object that leaves the table (no position) has its for-ever-looping cues stopped
    /// (`FUN_006036C0` → `FUN_00603D20(0, 0, 1)`): a track looping `0xFF` times and a cue looping
    /// `0xFF` times fade out and finish; a finite cue is left to play to its end, and the record
    /// lasts until it has.
    #[test]
    fn a_vanished_objects_forever_looping_cues_stop() {
        let mut looping_track = track(vec![], vec![sound(0.0, 0)]);
        looping_track.byte_00 = 0xFF;
        looping_track.unknown_04 = 0.0;
        looping_track.unknown_08 = 0.2;
        let mut looping_cue = multi(vec![track(vec![], vec![sound(0.0, 0)])], vec![], 1.0);
        looping_cue.byte_10 = 0xFF;
        looping_cue.unknown_1c = 0.0;
        looping_cue.unknown_20 = 0.2;
        let once = multi(vec![track(vec![], vec![sound(0.0, 0)])], vec![], 1.0);
        let mut eng = engine(
            vec![
                ("mod_track_forever", 1.0, CueBodySpec::MultiTrack(multi(vec![looping_track], vec![], 1.0))),
                ("mod_cue_forever", 1.0, CueBodySpec::MultiTrack(looping_cue)),
                ("mod_once", 1.0, CueBodySpec::MultiTrack(once)),
            ],
            LONG,
            2,
        );
        let p = Vec3::new(1.0, 0.0, 1.0);
        let track_forever = eng.cue_sound_on_object(5, Some(p), m2("mod_track_forever")).unwrap();
        let cue_forever = eng.cue_sound_on_object(5, Some(p), m2("mod_cue_forever")).unwrap();
        let finite = eng.cue_sound_on_object(5, Some(p), m2("mod_once")).unwrap();
        let mut rng = Lcg::game();
        let frame = |eng: &mut AudioEngine, rng: &mut Lcg, present: bool| {
            eng.update_object_emitters(0.1, rng, |o| (o == 5 && present).then_some(p));
            eng.tick(0.1);
            eng.render(4410);
        };
        for _ in 0..5 {
            frame(&mut eng, &mut rng, true);
        }
        for h in [track_forever, cue_forever, finite] {
            assert!(eng.cue_is_playing(h));
        }
        let finite_voice = eng.cue_voices(finite)[0];

        eng.update_object_emitters(0.1, &mut rng, |_| None);
        for h in [track_forever, cue_forever] {
            let voices = eng.cue_voices(h);
            assert!(!voices.is_empty());
            for v in voices {
                assert_eq!(eng.pool.get(v).unwrap().state, crate::voice::InstanceState::FadingOut, "{h:?} is stopped");
            }
        }
        assert_ne!(eng.pool.get(finite_voice).unwrap().state, crate::voice::InstanceState::FadingOut, "the finite cue plays on");

        for _ in 0..10 {
            frame(&mut eng, &mut rng, false);
        }
        assert!(!eng.cue_is_playing(track_forever));
        assert!(!eng.cue_is_playing(cue_forever));
        assert!(eng.cue_is_playing(finite));
        assert!(eng.object_emitter(5).is_some(), "the record lasts while a cue is on it");

        for _ in 0..30 {
            frame(&mut eng, &mut rng, false);
        }
        assert!(!eng.cue_is_playing(finite), "the 4 s wave has ended");
        assert_eq!(eng.object_emitter(5), None);
    }

    /// Object 0 is no object: the cue plays 2D.
    #[test]
    fn a_cue_on_object_zero_plays_2d() {
        let mut eng = positional_engine();
        let c = eng.cue_sound_on_object(0, Some(Vec3::new(1.0, 2.0, 3.0)), m2("mod_3d")).unwrap();
        assert_eq!(eng.cue_emitter(c), None);
        assert_eq!(eng.object_emitter(0), None);
        eng.tick(0.05);
        assert!(!eng.cue_instances(c)[0].positional);
    }

    /// The camera sets listener 0 each frame; a locked listener keeps its last pose with zero velocity,
    /// and a frame with no camera keeps the record (`FUN_00608AA0`).
    #[test]
    fn the_listener_follows_the_camera_unless_locked() {
        let mut eng = AudioEngine::default();
        let at = |x: f32| {
            let mut m = [0.0f32; 16];
            (m[0], m[5], m[10], m[15]) = (1.0, 1.0, 1.0, 1.0);
            (m[12], m[13], m[14]) = (x, 2.0, 3.0);
            m
        };
        eng.update_listener(Some(&at(10.0)), 0.5);
        assert_eq!(eng.listeners.mix_listener().position, Vec3::new(10.0, 2.0, 3.0));
        assert_eq!(eng.listeners.mix_listener().velocity, Vec3::new(20.0, 4.0, 6.0), "from the origin over 0.5 s");
        eng.update_listener(Some(&at(11.0)), 0.5);
        assert_eq!(eng.listeners.mix_listener().velocity, Vec3::new(2.0, 0.0, 0.0));
        eng.lock_listener_position(true);
        eng.update_listener(Some(&at(50.0)), 0.5);
        assert_eq!(eng.listeners.mix_listener().position, Vec3::new(11.0, 2.0, 3.0));
        assert_eq!(eng.listeners.mix_listener().velocity, Vec3::ZERO);
        eng.lock_listener_position(false);
        eng.update_listener(None, 0.5);
        assert_eq!(eng.listeners.mix_listener().position, Vec3::new(11.0, 2.0, 3.0));
        eng.update_listener(Some(&at(12.0)), 0.5);
        assert_eq!(eng.listeners.mix_listener().position, Vec3::new(12.0, 2.0, 3.0));
    }
}

/// Job `e_pal_lists`: the exe's bank-list functions against the exe's own bytes. Each test reads the vectors file
/// `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), builds the
/// port's containers from the bank bodies the row's list holds, calls the port's own item and compares what the exe
/// answered and wrote that the port keeps.
#[cfg(test)]
mod fn_vectors_e_pal_lists {
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// Every case, all of which must have returned.
    fn returned(v: &Vectors, rows: usize) -> Vec<&Case> {
        assert_eq!(v.cases.len(), rows, "rows in the vectors file");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returns");
        v.cases.iter().collect()
    }

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The argument slots of a bank-list spec: the engine buffer, the three list records, the three bank bodies and the
    /// holder of their addresses (its words, in order: engine, records, bodies).
    #[derive(Clone, Copy)]
    struct Slots {
        eng: usize,
        rec: [usize; 3],
        body: &'static [usize],
        holder: usize,
    }

    /// The exe's list of three bank records as one case holds it, read from `bufs` (the case's inputs, or its captured
    /// outputs for the buffers the function wrote).
    struct World<'a> {
        bufs: Vec<&'a [u8]>,
        addr: Vec<u32>,
        slots: Slots,
    }

    impl<'a> World<'a> {
        fn new(inputs: &'a [Vec<u8>], slots: Slots, bufs: Vec<&'a [u8]>) -> World<'a> {
            let h = &inputs[slots.holder];
            World { bufs, addr: (0..4 + slots.body.len()).map(|i| word(h, 4 * i)).collect(), slots }
        }

        fn of_inputs(c: &'a Case, slots: Slots) -> World<'a> {
            World::new(&c.inputs, slots, c.inputs.iter().map(|b| b.as_slice()).collect())
        }

        /// The record (0..3) the address names.
        fn rec_at(&self, addr: u32) -> Option<usize> {
            (0..3).find(|&k| self.addr[1 + k] == addr)
        }

        /// The body (0..3) a record points at.
        fn body_of(&self, rec: usize) -> usize {
            let p = word(self.bufs[self.slots.rec[rec]], 0);
            (0..self.slots.body.len()).find(|&m| self.addr[4 + m] == p).expect("a record points at one of the bodies")
        }

        /// The records on the list whose head is at `head` bytes into the engine buffer, in list order: the walk the exe
        /// makes, from the head's first link until the head again or an item word of 0.
        fn list(&self, head: usize) -> Vec<usize> {
            let eng = self.bufs[self.slots.eng];
            let sentinel = self.addr[0] + head as u32;
            let mut node = word(eng, head);
            let mut out = Vec::new();
            while node != sentinel {
                let k = (0..3).find(|&k| self.addr[1 + k] + 4 == node).expect("a node is a record's link");
                let rec = self.bufs[self.slots.rec[k]];
                if word(rec, 0xC) == 0 {
                    break;
                }
                out.push(k);
                node = word(rec, 4);
                assert!(out.len() <= 3, "the list is circular");
            }
            out
        }

        fn body(&self, m: usize) -> &'a [u8] {
            self.bufs[self.slots.body[m]]
        }
    }

    const SOUNDBANK_SLOTS: Slots = Slots { eng: 0, rec: [2, 3, 4], body: &[5, 6, 7], holder: 8 };

    /// `0x82F960`, [`AudioEngine::find_soundbank`]: the port's engine is given the banks of the exe's list in list order
    /// ([`AudioEngine::insert_soundbank`], the port's `0x82F5E0`), then asked for the row's hash. Every body holds one cue
    /// whose guid (`0xA0 + body`) says which body the port answered. A duplicated hash is the one place the two differ:
    /// the exe answers the first record of that hash, the port's map holds the last one loaded.
    #[test]
    fn fn_0082f960_find_soundbank() {
        let v = load(include_str!("../tests/fn_vectors/0082f960.vec"), "0x0082f960");
        let (mut hits, mut misses, mut duplicates) = (0, 0, 0);
        for c in returned(&v, 8) {
            let w = World::of_inputs(c, SOUNDBANK_SLOTS);
            assert_eq!(c.outputs[1], c.inputs[8], "case {} the holder of addresses is unchanged", c.index);
            let order = w.list(0x30);
            assert_eq!(order, [0, 1, 2], "case {} list", c.index);
            let mut eng = AudioEngine::default();
            for &k in &order {
                eng.insert_soundbank(Soundbank::parse(w.body(w.body_of(k))).expect("the body is a soundbank"));
            }
            let want = word(&c.inputs[1], 0);
            let port = eng.find_soundbank(want).map(|b| b.cues[0].guid);
            let body_hash = |m: usize| word(w.body(m), 4);
            let first = (0..3).find(|&m| body_hash(m) == want);
            let exe = match c.output_u32(0) {
                0 => None,
                a => Some(word(w.body(w.body_of(w.rec_at(a).expect("a record"))), 0x64)),
            };
            assert_eq!(exe, first.map(|m| word(w.body(m), 0x64)), "case {} the exe answers the first match", c.index);
            let matches = (0..3).filter(|&m| body_hash(m) == want).count();
            if matches > 1 {
                duplicates += 1;
                let last = (0..3).rev().find(|&m| body_hash(m) == want).map(|m| word(w.body(m), 0x64));
                assert_eq!(port, last, "case {} the port holds the last bank loaded under a hash", c.index);
            } else {
                assert_eq!(port, exe, "case {} answer", c.index);
            }
            if exe.is_some() {
                hits += 1;
            } else {
                misses += 1;
            }
        }
        assert!(hits >= 4 && misses >= 2 && duplicates == 2, "{hits} {misses} {duplicates}");
    }

    /// The port's engine holding the banks of the case's soundbank list, loaded in list order.
    fn engine_of_soundbanks(w: &World) -> AudioEngine {
        let mut eng = AudioEngine::default();
        for k in w.list(0x30) {
            eng.insert_soundbank(Soundbank::parse(w.body(w.body_of(k))).expect("the body is a soundbank"));
        }
        eng
    }

    /// `0x82E820`, [`AudioEngine::soundbank_cue`]: the cue the exe answers (a body offset; read its guid, gain and length
    /// words there) against the cue the port answers for the same `{hash, index word}`. The index is the low half of the
    /// word at `+4`, as the exe loads it. A duplicated hash: the exe answers the first bank, the port the last.
    #[test]
    fn fn_0082e820_soundbank_cue() {
        let v = load(include_str!("../tests/fn_vectors/0082e820.vec"), "0x0082e820");
        let (mut hits, mut misses, mut duplicates) = (0, 0, 0);
        for c in returned(&v, 12) {
            let w = World::of_inputs(c, SOUNDBANK_SLOTS);
            assert_eq!(c.outputs[1], c.inputs[8], "case {} the holder of addresses is unchanged", c.index);
            let eng = engine_of_soundbanks(&w);
            let q = &c.inputs[1];
            let port = (!q.is_empty())
                .then(|| eng.soundbank_cue(word(q, 0), (word(q, 4) & 0xFFFF) as u16))
                .flatten()
                .map(|cue| (cue.guid, cue.gain.to_bits(), cue.length_s.to_bits()));
            let exe = match c.output_u32(0) {
                0 => None,
                a => {
                    let m = (0..3).find(|&m| (w.addr[4 + m]..w.addr[4 + m] + 0x9C).contains(&a)).expect("inside a body");
                    let off = (a - w.addr[4 + m]) as usize;
                    Some((m, (word(w.body(m), off), word(w.body(m), off + 8), word(w.body(m), off + 0xC))))
                }
            };
            let matches: Vec<usize> = if q.is_empty() { Vec::new() } else { (0..3).filter(|&m| word(w.body(m), 4) == word(q, 0)).collect() };
            let index = q.get(4..8).map(|_| word(q, 4) & 0xFFFF);
            let present = !matches.is_empty() && index.is_some_and(|i| i < 2);
            assert_eq!(exe.is_some(), present, "case {} exe answers exactly when the bank and the index are there", c.index);
            if let Some((m, _)) = exe {
                assert_eq!(Some(m), matches.first().copied(), "case {} the exe answers the first bank", c.index);
            }
            if matches.len() > 1 && exe.is_some() {
                duplicates += 1;
                let last = *matches.last().expect("a match");
                let off = 0x64 + 0x18 * index.expect("an index") as usize;
                let want = (word(w.body(last), off), word(w.body(last), off + 8), word(w.body(last), off + 0xC));
                assert_eq!(port, Some(want), "case {} the port holds the last bank loaded under a hash", c.index);
            } else {
                assert_eq!(port, exe.map(|(_, cue)| cue), "case {} cue", c.index);
            }
            if exe.is_some() {
                hits += 1;
            } else {
                misses += 1;
            }
        }
        assert!(hits >= 6 && misses >= 5 && duplicates == 1, "{hits} {misses} {duplicates}");
    }

    const WAVEBANK_SLOTS: Slots = Slots { eng: 0, rec: [3, 4, 5], body: &[6, 7, 8], holder: 9 };

    /// The port's engine holding the banks of the case's wavebank list (at `+0x40`), registered in list order.
    fn engine_of_wavebanks(w: &World) -> AudioEngine {
        let mut eng = AudioEngine::default();
        for k in w.list(0x40) {
            eng.register_wavebank(Wavebank::parse(w.body(w.body_of(k))).expect("the body is a wavebank"));
        }
        eng
    }

    /// The clip hash of a wavebank body's first record, which names the body in these specs.
    fn first_clip_hash(body: &[u8]) -> u32 {
        word(body, word(body, 0x10) as usize)
    }

    /// `0x82E870`, [`AudioEngine::find_wavebank`]: the bank the exe answers (its body) against the bank the port answers for
    /// the row's hash, named by the clip hash of its first record. The exe's two out words (the record's descriptor words at
    /// `+0x10` / `+0x14`) are checked against the record's own words; the port keeps no such words. A duplicated hash: the
    /// exe answers the first bank, the port the last registered.
    #[test]
    fn fn_0082e870_find_wavebank() {
        let v = load(include_str!("../tests/fn_vectors/0082e870.vec"), "0x0082e870");
        let (mut hits, mut misses, mut duplicates) = (0, 0, 0);
        for c in returned(&v, 8) {
            let w = World::of_inputs(c, WAVEBANK_SLOTS);
            let eng = engine_of_wavebanks(&w);
            let want = word(&c.inputs[1], 0);
            let port = eng.find_wavebank(want).map(|b| b.clips[0].clip_hash);
            let matches: Vec<usize> = (0..3).filter(|&m| word(w.body(m), 4) == want).collect();
            let out = &c.outputs[1];
            let exe = match c.output_u32(0) {
                0 => {
                    assert_eq!(out[..], [0xCD; 8], "case {} a miss leaves the out words at the spec's fill", c.index);
                    None
                }
                a => {
                    let m = (0..3).find(|&m| w.addr[4 + m] == a).expect("a body");
                    let rec = w.bufs[w.slots.rec[(0..3).find(|&k| w.body_of(k) == m).expect("its record")]];
                    assert_eq!(out[..4], rec[0x10..0x14], "case {} out word 0 is the record's +0x10", c.index);
                    assert_eq!(out[4..], rec[0x14..0x18], "case {} out word 1 is the record's +0x14", c.index);
                    Some((m, first_clip_hash(w.body(m))))
                }
            };
            assert_eq!(exe.map(|(m, _)| m), matches.first().copied(), "case {} the exe answers the first match", c.index);
            if matches.len() > 1 {
                duplicates += 1;
                let last = *matches.last().expect("a match");
                assert_eq!(port, Some(first_clip_hash(w.body(last))), "case {} the port holds the last bank registered", c.index);
            } else {
                assert_eq!(port, exe.map(|(_, h)| h), "case {} bank", c.index);
            }
            if exe.is_some() {
                hits += 1;
            } else {
                misses += 1;
            }
        }
        assert!((hits, misses, duplicates) == (5, 3, 2), "{hits} {misses} {duplicates}");
    }

    /// `0x82E8B0`, [`AudioEngine::wavebank_streamed`]: the exe's `al` against the port's answer for the row's hash. The
    /// reference is a pointer (null in one row). A duplicated hash: the exe answers the first bank, the port the last
    /// registered; the one row where that changes the answer is counted.
    #[test]
    fn fn_0082e8b0_wavebank_streamed() {
        let slots = Slots { eng: 1, rec: [2, 3, 4], body: &[5, 6, 7], holder: 8 };
        let v = load(include_str!("../tests/fn_vectors/0082e8b0.vec"), "0x0082e8b0");
        let (mut streamed, mut embedded, mut absent, mut differs) = (0, 0, 0, 0);
        for c in returned(&v, 7) {
            let w = World::of_inputs(c, slots);
            assert_eq!(c.outputs[1], c.inputs[8], "case {} the holder of addresses is unchanged", c.index);
            let eng = engine_of_wavebanks(&w);
            let q = &c.inputs[0];
            let exe = c.output_u32(0) & 0xFF;
            assert!(exe <= 1, "case {} al is a bool", c.index);
            let matches: Vec<usize> = if q.is_empty() { Vec::new() } else { (0..3).filter(|&m| word(w.body(m), 4) == word(q, 0)).collect() };
            let want_exe = matches.first().is_some_and(|&m| w.body(m)[0xA] != 0);
            assert_eq!(exe == 1, want_exe, "case {} the exe answers for the first bank of the hash", c.index);
            let port = !q.is_empty() && eng.wavebank_streamed(word(q, 0));
            if matches.len() > 1 {
                let last = *matches.last().expect("a match");
                assert_eq!(port, w.body(last)[0xA] != 0, "case {} the port answers for the last bank registered", c.index);
                differs += u32::from(port != want_exe);
            } else {
                assert_eq!(port, exe == 1, "case {} streamed", c.index);
            }
            match (matches.first(), exe) {
                (None, _) => absent += 1,
                (Some(_), 1) => streamed += 1,
                (Some(_), _) => embedded += 1,
            }
        }
        assert_eq!((streamed, embedded, absent, differs), (2, 3, 2, 1));
    }

    /// `0x82E790`, [`AudioEngine::wavebank_clip`]: the record the exe answers (a body offset: the first record's offset
    /// from the body header plus stride times the index) against the clip the port answers, for an index inside the bank.
    /// The exe does not compare the index with the record count; at or past the count it answers an address past the
    /// table and the port answers nothing (counted). The exe's two out words are checked against the record's descriptor
    /// words and the body-to-record distance; the port keeps none of them. A duplicated hash: the exe answers the first
    /// bank, the port the last registered.
    #[test]
    fn fn_0082e790_wavebank_clip() {
        use crate::wave::{stream_name_field, HEADER_SIZE, RECORD_SIZE};
        let v = load(include_str!("../tests/fn_vectors/0082e790.vec"), "0x0082e790");
        let (mut inside, mut past, mut absent, mut duplicates) = (0, 0, 0, 0);
        for c in returned(&v, 12) {
            let w = World::of_inputs(c, WAVEBANK_SLOTS);
            let eng = engine_of_wavebanks(&w);
            let q = &c.inputs[1];
            let obj = &c.outputs[1];
            let index = (!q.is_empty()).then(|| (word(q, 4) & 0xFFFF) as usize);
            let matches: Vec<usize> = if q.is_empty() { Vec::new() } else { (0..3).filter(|&m| word(w.body(m), 4) == word(q, 0)).collect() };
            let port = index.and_then(|i| eng.wavebank_clip(word(q, 0), i as u16));
            let a = c.output_u32(0);
            let (Some(&m), Some(i)) = (matches.first(), index) else {
                assert_eq!(a, 0, "case {} no bank, no record", c.index);
                assert!(port.is_none(), "case {} port: no bank, no clip", c.index);
                assert_eq!(obj[..], [0xCD; 8], "case {} the out words stay", c.index);
                absent += 1;
                continue;
            };
            let body = w.body(m);
            let off = word(body, 0x10) as usize + 0x24 * i;
            assert_eq!(a, w.addr[4 + m] + off as u32, "case {} the record's address", c.index);
            let rec = w.bufs[w.slots.rec[(0..3).find(|&k| w.body_of(k) == m).expect("its record")]];
            assert_eq!(obj[..4], rec[0x10..0x14], "case {} out word 0", c.index);
            let moved = word(rec, 0x14).wrapping_add(w.addr[4 + m].wrapping_sub(a));
            assert_eq!(word(obj, 4), moved, "case {} out word 1", c.index);
            let last = *matches.last().expect("a match");
            let (bank_m, dup) = if matches.len() > 1 { (last, true) } else { (m, false) };
            let bank = eng.find_wavebank(word(q, 0)).expect("the port holds the bank");
            let count = bank.clips.len();
            if i < count {
                let clip = port.expect("a clip inside the bank");
                let bb = w.body(bank_m);
                assert_eq!(clip.clip_hash, word(bb, word(bb, 0x10) as usize + 0x24 * i), "case {} clip", c.index);
                if !dup {
                    let header = match &bank.stream_name {
                        Some(n) => HEADER_SIZE + stream_name_field(n.len()),
                        None => HEADER_SIZE,
                    };
                    assert_eq!(off, header + RECORD_SIZE * i, "case {} the record's offset from the port's layout", c.index);
                    inside += 1;
                } else {
                    duplicates += 1;
                }
            } else {
                assert!(port.is_none(), "case {} the port has no clip past its records", c.index);
                past += 1;
            }
        }
        assert_eq!((inside, past, absent, duplicates), (6, 3, 2, 1));
    }

    /// The case's buffers with the captured outputs `written` (pairs of argument slot and output index) in place of the
    /// inputs of those slots: what the function left in the buffers it wrote.
    fn after<'a>(c: &'a Case, slots: Slots, written: &[(usize, usize)]) -> World<'a> {
        let bufs = (0..c.inputs.len())
            .map(|i| match written.iter().find(|(slot, _)| *slot == i) {
                Some(&(_, out)) => c.outputs[out].as_slice(),
                None => c.inputs[i].as_slice(),
            })
            .collect();
        World::new(&c.inputs, slots, bufs)
    }

    /// `0x82F420`, [`AudioEngine::register_wavebank`]: the exe adds a record for the request's body at the end of the list
    /// and answers the hash the body repeats at `+0x0C`; the port is given the same list, then the same body (parsed by
    /// [`Wavebank::parse`]), and must hold the banks of the exe's list afterwards under the same answer. Compared: the
    /// answer, the list after (its banks and their order), the count word `+0x4C`; the exe's record words
    /// (`+0x00`, `+0x10`, `+0x14`) are checked against the request's. Differences, counted: an embedded bank whose request
    /// word `+8` is 0 is refused by the exe and registered by the port (the port keeps no such word); a body whose
    /// version byte is not `0x1D` is refused by both.
    #[test]
    fn fn_0082f420_register_wavebank() {
        let slots = Slots { eng: 1, rec: [2, 3, 4], body: &[5, 6, 7, 8], holder: 9 };
        let v = load(include_str!("../tests/fn_vectors/0082f420.vec"), "0x0082f420");
        let (mut added, mut gated, mut refused) = (0, 0, 0);
        for c in returned(&v, 7) {
            let pre = World::of_inputs(c, slots);
            assert_eq!((pre.addr[3], pre.addr[6], pre.addr[7]), (0x0E0005F0, 0x0E000A10, 0x0E000B80), "the spec's pool addresses");
            let mut eng = engine_of_wavebanks(&pre);
            assert_eq!(eng.wavebanks.len(), 2, "case {} list before", c.index);
            let req = &c.inputs[0];
            let m = (0..4).find(|&m| pre.addr[4 + m] == word(req, 0)).expect("the request names a body");
            let post = after(c, slots, &[(1, 1), (2, 2), (3, 3), (4, 4)]);
            let exe_list = post.list(0x40);
            let ret = c.output_u32(0);
            let parsed = Wavebank::parse(pre.body(m));
            match (parsed, ret) {
                (Err(_), r) => {
                    assert_eq!((r, exe_list.as_slice()), (0, &[0, 1][..]), "case {} both refuse", c.index);
                    assert_eq!(word(post.bufs[1], 0x4C), 2, "case {} count", c.index);
                    refused += 1;
                }
                (Ok(bank), 0) => {
                    assert_eq!(exe_list, [0, 1], "case {} the exe refuses and leaves the list", c.index);
                    assert_eq!(eng.register_wavebank(bank), word(pre.body(m), 0xC), "case {} the port registers it", c.index);
                    assert_eq!((req[8..12] == [0; 4], pre.body(m)[0xA]), (true, 0), "case {} the exe's gate: embedded, word +8 = 0", c.index);
                    gated += 1;
                }
                (Ok(bank), r) => {
                    assert_eq!(eng.register_wavebank(bank), r, "case {} answer", c.index);
                    assert_eq!(exe_list, [0, 1, 2], "case {} list after", c.index);
                    assert_eq!(word(post.bufs[1], 0x4C), 3, "case {} count after", c.index);
                    let rec = post.bufs[4];
                    assert_eq!(word(rec, 0), word(req, 0), "case {} record body", c.index);
                    assert_eq!((word(rec, 0x10), word(rec, 0x14)), (word(req, 8), word(req, 4)), "case {} record words", c.index);
                    let hashes: Vec<u32> = exe_list.iter().map(|&k| word(post.body(post.body_of(k)), 4)).collect();
                    assert_eq!(eng.wavebanks.len(), hashes.len(), "case {} banks after", c.index);
                    for h in hashes {
                        assert!(eng.find_wavebank(h).is_some(), "case {} bank {h:#x} resident", c.index);
                    }
                    added += 1;
                }
            }
        }
        assert_eq!((added, gated, refused), (4, 1, 2));
    }

    /// `0x82F5E0`, [`AudioEngine::insert_soundbank`]: the exe adds a record for the body at the end of the soundbank list
    /// (allocating the record and, in `0x82E370`, the selection-state arrays) and answers the hash the body repeats at
    /// `+0x0C`, or 0 for a version byte other than `0x1D`; the port is given the same list and the same body (parsed by
    /// [`Soundbank::parse`]) and must answer the same hash and hold the banks of the exe's list afterwards. The exe's
    /// group state array (count word, then every state `0xFFFFFFFF`) corresponds to the port's lazily-initialised state
    /// maps, which hold nothing for the new bank. Of the exe's per-cue array (0x18-byte elements) only the count word is
    /// compared: the port has no such element. The exe's record words are checked against the body and the arrays.
    #[test]
    fn fn_0082f5e0_insert_soundbank() {
        let slots = Slots { eng: 1, rec: [2, 3, 4], body: &[5, 6, 0], holder: 9 };
        let v = load(include_str!("../tests/fn_vectors/0082f5e0.vec"), "0x0082f5e0");
        let (mut added, mut refused) = (0, 0);
        for c in returned(&v, 4) {
            let pre = World::of_inputs(c, slots);
            let (rn, st1, st2) = (pre.addr[3], word(&c.inputs[9], 0x1C), word(&c.inputs[9], 0x20));
            assert_eq!((rn, st1, st2), (0x0E000680, 0x0E000AF0, 0x0E000C30), "the spec's pool addresses");
            let mut eng = engine_of_soundbanks(&pre);
            assert_eq!(eng.soundbanks.len(), 2, "case {} list before", c.index);
            let post = after(c, slots, &[(1, 1), (2, 2), (3, 3), (4, 4)]);
            let exe_list = post.list(0x30);
            let ret = c.output_u32(0);
            match (Soundbank::parse(&c.inputs[0]), ret) {
                (Err(_), r) => {
                    assert_eq!((r, exe_list.as_slice()), (0, &[0, 1][..]), "case {} both refuse", c.index);
                    assert_eq!(word(post.bufs[1], 0x3C), 2, "case {} count", c.index);
                    refused += 1;
                }
                (Ok(bank), r) => {
                    let cues = bank.cues.len() as u32;
                    let groups = bank.groups.len() as u32;
                    let hash = bank.bank_hash;
                    assert_ne!(r, 0, "case {} the exe adds the bank", c.index);
                    // States left under this hash and under another one: the insert drops the first kind only.
                    let other = hash ^ 1;
                    for h in [hash, other] {
                        eng.group_state.insert((h, 0), 7);
                        eng.slot_state.insert((h, 0, 0), 7);
                    }
                    assert_eq!(eng.insert_soundbank(bank), r, "case {} answer", c.index);
                    assert!(eng.group_state.contains_key(&(other, 0)), "case {} another bank keeps its group state", c.index);
                    assert!(eng.slot_state.contains_key(&(other, 0, 0)), "case {} another bank keeps its slot state", c.index);
                    assert_eq!(exe_list, [0, 1, 2], "case {} list after", c.index);
                    assert_eq!(word(post.bufs[1], 0x3C), 3, "case {} count after", c.index);
                    let rec = post.bufs[4];
                    assert_eq!(word(rec, 0), pre.addr[6], "case {} record body", c.index);
                    assert_eq!((word(rec, 0x20), word(rec, 0x24)), (st1 + 4, st2 + 4), "case {} state arrays", c.index);
                    let (cue_states, group_states) = (&c.outputs[5], &c.outputs[6]);
                    assert_eq!((word(cue_states, 0), word(group_states, 0)), (cues, groups), "case {} counts", c.index);
                    for g in 0..groups as usize {
                        assert_eq!(word(group_states, 4 + 4 * g), STATE_INIT, "case {} group state {g}", c.index);
                    }
                    assert!(eng.group_state.keys().all(|(b, _)| *b != hash), "case {} the port starts with no group state", c.index);
                    assert!(eng.slot_state.keys().all(|(b, _, _)| *b != hash), "case {} the port starts with no slot state", c.index);
                    let hashes: Vec<u32> = exe_list.iter().map(|&k| word(post.body(post.body_of(k)), 4)).collect();
                    assert_eq!(eng.soundbanks.len(), hashes.len(), "case {} banks after", c.index);
                    for h in hashes {
                        assert!(eng.find_soundbank(h).is_some(), "case {} bank {h:#x} resident", c.index);
                    }
                    added += 1;
                }
            }
        }
        assert_eq!((added, refused), (2, 2));
    }

    /// `0x82F640`, [`AudioEngine::unload_wavebank`]: the exe removes the record whose body is the pointer in `edx` and
    /// answers `al` = 1 (0 when no record has it); the port is given the same list and asked to unload the bank that body
    /// holds (by its hash: the port keys banks by hash, the exe by body address). Compared: the answer, the banks left
    /// resident against the exe's list after, the count word. The exe's out words (`body`, the record's `+0x14` and `+0x10`
    /// words), its call of `0x82F8A0` (once, with the body and the engine) and the freed record are read on the exe's
    /// side only. Counted differences: with the count word at 0 the exe finds the record but leaves its node linked, and the
    /// port removes the bank.
    #[test]
    fn fn_0082f640_unload_wavebank() {
        let slots = Slots { eng: 0, rec: [3, 4, 5], body: &[6, 7, 8, 9], holder: 10 };
        let v = load(include_str!("../tests/fn_vectors/0082f640.vec"), "0x0082f640");
        let (mut removed, mut absent, mut stale) = (0, 0, 0);
        for c in returned(&v, 6) {
            let pre = World::of_inputs(c, slots);
            assert_eq!((pre.addr[4], pre.addr[5], pre.addr[6], pre.addr[7]), (0x0E000720, 0x0E000890, 0x0E000A10, 0x0E000B60), "the spec's pool addresses");
            let mut eng = engine_of_wavebanks(&pre);
            assert_eq!(eng.wavebanks.len(), 3, "case {} list before", c.index);
            let post = after(c, slots, &[(0, 1), (2, 2), (3, 3), (4, 4), (5, 5)]);
            let exe_list = post.list(0x40);
            let found = c.output_u32(0) & 0xFF;
            let tgt = word(&c.inputs[1], 0);
            let calls = &c.outputs[7];
            let m = (0..4).find(|&m| pre.addr[4 + m] == tgt);
            let listed = m.filter(|&m| m < 3);
            assert_eq!(found, u32::from(listed.is_some()), "case {} the exe finds exactly the listed bodies", c.index);
            let out = &c.outputs[2];
            match listed {
                Some(m) => {
                    let rec = pre.bufs[pre.slots.rec[(0..3).find(|&k| pre.body_of(k) == m).expect("its record")]];
                    assert_eq!(word(out, 0), tgt, "case {} out body", c.index);
                    assert_eq!((word(out, 4), word(out, 8)), (word(rec, 0x14), word(rec, 0x10)), "case {} out words", c.index);
                    assert_eq!(word(calls, 0), 1, "case {} releases the bank's instances once", c.index);
                    assert_eq!((word(calls, 12), word(calls, 16)), (tgt, pre.addr[0]), "case {} release args", c.index);
                    let hash = word(pre.body(m), 4);
                    assert!(eng.unload_wavebank(hash), "case {} the port unloads it", c.index);
                    if word(&c.inputs[0], 0x4C) == 0 {
                        assert_eq!(exe_list, [0, 1, 2], "case {} the exe leaves the node linked when the count is 0", c.index);
                        assert_eq!(eng.wavebanks.len(), 2, "case {} the port drops the bank", c.index);
                        stale += 1;
                    } else {
                        let want: Vec<usize> = (0..3).filter(|&k| k != m).collect();
                        assert_eq!(exe_list, want, "case {} list after", c.index);
                        assert_eq!(word(post.bufs[0], 0x4C), 2, "case {} count after", c.index);
                        assert_eq!(eng.wavebanks.len(), exe_list.len(), "case {} banks after", c.index);
                        for k in exe_list {
                            assert!(eng.find_wavebank(word(post.body(post.body_of(k)), 4)).is_some(), "case {} bank kept", c.index);
                        }
                        removed += 1;
                    }
                }
                None => {
                    assert_eq!(exe_list, [0, 1, 2], "case {} list untouched", c.index);
                    assert_eq!(word(calls, 0), 0, "case {} no release call", c.index);
                    assert_eq!(out[..], [0xCD; 12], "case {} out words untouched", c.index);
                    if m == Some(3) {
                        assert!(!eng.unload_wavebank(word(pre.body(3), 4)), "case {} the port holds no such bank", c.index);
                    }
                    assert_eq!(eng.wavebanks.len(), 3, "case {} banks after", c.index);
                    absent += 1;
                }
            }
        }
        assert_eq!((removed, absent, stale), (3, 2, 1));
    }

    /// `0x82F6C0`, [`AudioEngine::unload_soundbank`]: the exe removes the record whose body is the pointer in `ecx` and
    /// answers `al` = 1 (0 when no record has it); the port is given the same list and unloads the bank that body holds
    /// (by its hash). Compared: the answer, the banks left resident against the exe's list after, the count word. The
    /// exe's calls are read on its side: for every started cue whose bank is the removed one it stops the cue (`0x835720`,
    /// argument 1, the instance in `edi`), in list order, then releases the bank's instances once (`0x82F7E0`, with the
    /// body and the engine); the port stops and releases nothing (it logs `[unported] 0x0082F7E0`).
    #[test]
    fn fn_0082f6c0_unload_soundbank() {
        let slots = Slots { eng: 1, rec: [2, 3, 4], body: &[5, 6, 7, 8], holder: 13 };
        let v = load(include_str!("../tests/fn_vectors/0082f6c0.vec"), "0x0082f6c0");
        let (mut removed, mut absent, mut stops) = (0, 0, 0);
        for c in returned(&v, 6) {
            let pre = World::of_inputs(c, slots);
            let h = &c.inputs[13];
            assert_eq!(
                [pre.addr[4], pre.addr[5], pre.addr[6], pre.addr[7]],
                [0x0E000610, 0x0E0007B0, 0x0E000950, 0x0E000AF0],
                "the spec's pool addresses"
            );
            let (i0, i1) = (word(h, 0x20), word(h, 0x24));
            let mut eng = engine_of_soundbanks(&pre);
            assert_eq!(eng.soundbanks.len(), 3, "case {} list before", c.index);
            let post = after(c, slots, &[(1, 1), (2, 2), (3, 3), (4, 4)]);
            let exe_list = post.list(0x30);
            let found = c.output_u32(0) & 0xFF;
            let tgt = word(&c.inputs[0], 0);
            let calls = &c.outputs[6];
            let m = (0..4).find(|&m| pre.addr[4 + m] == tgt);
            let listed = m.filter(|&m| m < 3);
            assert_eq!(found, u32::from(listed.is_some()), "case {} the exe finds exactly the listed bodies", c.index);
            match listed {
                Some(m) => {
                    let hash = word(pre.body(m), 4);
                    assert!(eng.unload_soundbank(hash), "case {} the port unloads it", c.index);
                    let want: Vec<usize> = (0..3).filter(|&k| k != m).collect();
                    assert_eq!(exe_list, want, "case {} list after", c.index);
                    assert_eq!(word(post.bufs[1], 0x3C), 2, "case {} count after", c.index);
                    assert_eq!(eng.soundbanks.len(), exe_list.len(), "case {} banks after", c.index);
                    for k in exe_list {
                        assert!(eng.find_soundbank(word(post.body(post.body_of(k)), 4)).is_some(), "case {} bank kept", c.index);
                    }
                    // The calls: a stop (stub 0: flag, the cue instance in edi) per cue of the removed bank, then the release.
                    let cues: Vec<u32> = [(i0, 11), (i1, 12)]
                        .into_iter()
                        .filter(|&(_, slot)| word(&c.inputs[slot], 0) == hash)
                        .map(|(inst, _)| inst)
                        .collect();
                    let n = word(calls, 0) as usize;
                    assert_eq!(n, cues.len() + 1, "case {} calls", c.index);
                    let at = |i: usize| (word(calls, 4 + 16 * i), word(calls, 12 + 16 * i), word(calls, 16 + 16 * i));
                    for (i, &inst) in cues.iter().enumerate() {
                        assert_eq!(at(i), (0, 1, inst), "case {} stop {i}", c.index);
                    }
                    assert_eq!(at(cues.len()), (1, tgt, pre.addr[0]), "case {} release", c.index);
                    stops += cues.len();
                    removed += 1;
                }
                None => {
                    assert_eq!(exe_list, [0, 1, 2], "case {} list untouched", c.index);
                    assert_eq!(word(calls, 0), 0, "case {} no calls", c.index);
                    if m == Some(3) {
                        assert!(!eng.unload_soundbank(word(pre.body(3), 4)), "case {} the port holds no such bank", c.index);
                    }
                    assert_eq!(eng.soundbanks.len(), 3, "case {} banks after", c.index);
                    absent += 1;
                }
            }
        }
        assert_eq!((removed, absent, stops), (4, 2, 4));
    }

    /// `0x82F4B0`, [`AudioEngine::wavebank_resident_size`]: the exe's `al` and out word against the port's answer on the same
    /// body bytes, the port's alignment closure answering what the exe's device stub does (`0x800`). The exe's calls
    /// are read: the device's method (stub 2) once for a valid embedded body and never otherwise, which the port's closure
    /// must match; the one-time device set-up the exe makes before the first such call (`0x830640`, `0x9EE331(0xB03A50)`,
    /// stubs 0 and 1, when the guard word is clear) is not modelled by the port.
    #[test]
    fn fn_0082f4b0_wavebank_resident_size() {
        let v = load(include_str!("../tests/fn_vectors/0082f4b0.vec"), "0x0082f4b0");
        let (mut sized, mut refused, mut aligned, mut set_ups) = (0, 0, 0, 0);
        for c in returned(&v, 12) {
            let body = &c.inputs[0];
            let guard_clear = word(&c.inputs[2], 0) & 1 == 0;
            let mut asked = 0;
            let port = AudioEngine::wavebank_resident_size(body, || {
                asked += 1;
                0x800
            });
            let ok = c.output_u32(0) & 0xFF;
            let calls = &c.outputs[2];
            let n = word(calls, 0) as usize;
            let mut at = 4;
            let mut stubs = Vec::new();
            for _ in 0..n {
                let index = word(calls, at);
                let args = [0usize, 1, 0][index as usize];
                stubs.push(index);
                at += 8 + 4 * args;
            }
            assert_eq!(at, calls.len(), "case {} calls blob", c.index);
            let device = stubs.iter().filter(|&&s| s == 2).count();
            match port {
                Some(size) => {
                    assert_eq!(ok, 1, "case {} the exe answers", c.index);
                    assert_eq!(word(&c.outputs[1], 0), size, "case {} size", c.index);
                    assert_eq!(device, asked, "case {} the device is asked as often", c.index);
                    if body[0xA] == 0 {
                        assert_eq!(device, 1, "case {} an embedded bank asks once", c.index);
                        aligned += 1;
                        if guard_clear {
                            assert_eq!(stubs, [0, 1, 2], "case {} the one-time set-up comes first", c.index);
                            set_ups += 1;
                        }
                    } else {
                        assert_eq!(stubs, Vec::<u32>::new(), "case {} a streamed bank calls nothing", c.index);
                    }
                    sized += 1;
                }
                None => {
                    assert_eq!(ok, 0, "case {} the exe refuses", c.index);
                    assert_eq!(c.outputs[1][..], [0xCD; 4], "case {} out untouched", c.index);
                    assert_eq!((n, asked), (0, 0), "case {} nothing called", c.index);
                    refused += 1;
                }
            }
        }
        assert_eq!((sized, refused, aligned, set_ups), (11, 1, 5, 2));
    }
}
