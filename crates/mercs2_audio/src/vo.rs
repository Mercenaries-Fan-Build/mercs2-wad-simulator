//! Voice-over (VO) — priority-arbitrated dialogue.
//!
//! **Oracle (PC `mercs2_unpacked.exe`, drm-free export `pc-v10-drmfree`):**
//! * `VO.Cue` shim `0x005E9DE0` and `VO.CueWithoutSubtitles` shim `0x005E9F40` read the same arguments
//!   (speaker, cue name, optional callback + args table, priority, net flag) and differ only in the
//!   subtitle flag they pass on (`1` for `Cue`, `0` for `CueWithoutSubtitles`). The cue name goes
//!   through `Hash_String` (`FUN_00824270` via `FUN_0059FB00`): the pandemic `m2` hash.
//! * The shim returns `FUN_004B86E0(accepted)`: a Lua boolean (tag 1, `param != 0`).
//! * `VO.PRIORITY_*` are the postamble chunk's values at file offset `0x7BA910`:
//!   `CINEMATIC = 0`, `SCRIPTED_BRIEFING = 1`, `SCRIPTED_CONTRACT = 2`, `SCRIPTED_BOUNTIES = 3`,
//!   `SCRIPTED_FREEPLAY = 4`, `CHATTER = 5` (PROVEN from the bytes).
//! * The cue-start path (`0x005E9DE0` → `thunk_FUN_028da000` → `0x00515000` → `[0x02455930]` →
//!   `0x024BC490` / `0x01AAFF10`) runs through SecuROM indirections; the arbitration rule inside it is
//!   not read. The rule modelled here is the one `MrxVoSequence` applies before it calls `VO.Cue`:
//!   a line with priority `<=` the playing line's pre-empts it (INFERRED at the engine level).
//! * The VO dispatcher `FUN_00515300` reports each line's end to Lua as the state `"complete"` or
//!   `"cancel"` (strings `0x00BB3774` / `0x00BB376C`; PROVEN).
//! * `VO.Cancel` (`FUN_005150D0`) fires the cancel callback of the line it removes.

use crate::engine::CueHandle;

/// A VO priority: the value of a `VO.PRIORITY_*` constant. A **lower** number is a higher priority
/// (`CINEMATIC` = 0 pre-empts everything); see the module docs for the arbitration rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct VoPriority(pub i64);

impl VoPriority {
    /// `VO.PRIORITY_CINEMATIC`.
    pub const CINEMATIC: VoPriority = VoPriority(0);
    /// `VO.PRIORITY_SCRIPTED_BRIEFING`.
    pub const SCRIPTED_BRIEFING: VoPriority = VoPriority(1);
    /// `VO.PRIORITY_SCRIPTED_CONTRACT` (the `MrxVoSequence` default).
    pub const SCRIPTED_CONTRACT: VoPriority = VoPriority(2);
    /// `VO.PRIORITY_SCRIPTED_BOUNTIES`.
    pub const SCRIPTED_BOUNTIES: VoPriority = VoPriority(3);
    /// `VO.PRIORITY_SCRIPTED_FREEPLAY`. The `VO.Cue` shim uses it when the priority argument is not a
    /// number (`0x005E9DE0`: `auStack_20[0] = 4` when `FUN_0059F820` reads nothing).
    pub const SCRIPTED_FREEPLAY: VoPriority = VoPriority(4);
    /// `VO.PRIORITY_CHATTER`.
    pub const CHATTER: VoPriority = VoPriority(5);
}

/// How a VO line ended, as the dispatcher reports it to its callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoEnd {
    /// The line played to its end (`"complete"`).
    Complete,
    /// The line was cancelled, pre-empted, or has no sound data (`"cancel"`).
    Cancel,
}

/// A VO line currently owned by the manager.
#[derive(Clone, Debug)]
pub struct VoLine {
    /// The line's id, which the script host keys its callback by.
    pub id: u32,
    /// The speaker's guid (`VO.Cue`'s first argument).
    pub speaker: u64,
    /// The cue's `m2` hash (`pandemic_hash_m2` of the cue name).
    pub cue: u32,
    /// Its arbitration priority.
    pub priority: VoPriority,
    /// Whether subtitles are requested (`VO.Cue` = true, `VO.CueWithoutSubtitles` = false). Recorded
    /// only: subtitles are not wired in this port yet.
    pub subtitles: bool,
    /// The net-replication flag (`VO.Cue`'s last argument; default true). Recorded only: no network
    /// replication of VO lines is wired yet.
    pub net: bool,
    /// Paused (`VO.Pause`).
    pub paused: bool,
    /// The cue playback carrying the line's samples. `None` when the sound data has no such cue, so the
    /// line ends as [`VoEnd::Cancel`] at the next poll.
    pub playback: Option<CueHandle>,
}

/// The result of a `VO.Cue` that the manager looked at.
#[derive(Clone, Debug)]
pub enum VoCue {
    /// The line is refused: the playing line has a higher priority (`VO.Cue` returns `false`).
    Rejected,
    /// The line is accepted as the active line. `displaced` is the line it pre-empted, which ends as
    /// [`VoEnd::Cancel`].
    Accepted { id: u32, displaced: Option<VoLine> },
}

/// The VO manager (`DAT_01175dbc`): one arbitrated active line.
#[derive(Clone, Debug, Default)]
pub struct VoManager {
    active: Option<VoLine>,
    /// `VO.SetCinematicMode` — ducks non-cinematic categories while a cinematic plays.
    cinematic_mode: bool,
    /// The id the next accepted line gets.
    next_id: u32,
}

impl VoManager {
    /// Empty manager.
    pub fn new() -> VoManager {
        VoManager::default()
    }

    /// `VO.Cue(speaker, cue, …)`: arbitrate the line. A line whose priority is **lower or equal** to
    /// the playing line's (a paused line never blocks) pre-empts it; a line with a higher number is
    /// [`VoCue::Rejected`]. The caller attaches the playback with [`set_active_playback`](Self::set_active_playback).
    pub fn cue(&mut self, speaker: u64, cue: u32, priority: VoPriority, subtitles: bool, net: bool) -> VoCue {
        if let Some(cur) = &self.active {
            if !cur.paused && priority > cur.priority {
                return VoCue::Rejected;
            }
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let line = VoLine { id, speaker, cue, priority, subtitles, net, paused: false, playback: None };
        let displaced = self.active.replace(line);
        VoCue::Accepted { id, displaced }
    }

    /// Attach the cue playback that carries the active line's samples (so cancel can stop it).
    pub fn set_active_playback(&mut self, handle: CueHandle) {
        if let Some(l) = &mut self.active {
            l.playback = Some(handle);
        }
    }

    /// `VO.Cancel(speaker, cue)` (`FUN_005150D0`): remove the active line when its speaker is `speaker`
    /// and `cue` is `0` (any line of that speaker) or equal to the line's cue. Returns the removed line.
    pub fn cancel(&mut self, speaker: u64, cue: u32) -> Option<VoLine> {
        let matches = self.active.as_ref().is_some_and(|l| l.speaker == speaker && (cue == 0 || l.cue == cue));
        if matches { self.active.take() } else { None }
    }

    /// `VO.CancelAll`: remove the active line, whoever speaks it.
    pub fn cancel_all(&mut self) -> Option<VoLine> {
        self.active.take()
    }

    /// `VO.Pause` / `VO.Unpause` on the active line.
    pub fn set_paused(&mut self, paused: bool) {
        if let Some(l) = &mut self.active {
            l.paused = paused;
        }
    }

    /// `VO.SetCinematicMode(bEnable)`.
    pub fn set_cinematic_mode(&mut self, enable: bool) {
        self.cinematic_mode = enable;
    }
    /// Is cinematic mode active?
    pub fn cinematic_mode(&self) -> bool {
        self.cinematic_mode
    }

    /// The active line, if any.
    pub fn active(&self) -> Option<&VoLine> {
        self.active.as_ref()
    }

    /// True if a line is currently owned (playing or paused).
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// Remove and return the active line.
    pub fn clear_active(&mut self) -> Option<VoLine> {
        self.active.take()
    }
}
