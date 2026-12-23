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
//! * The manager (`[0x01175DBC]` = `0x00D89E68`, vtable `0x00BB049C`) holds up to 32 lines at once and
//!   arbitrates per speaker: a line is refused while its speaker has a line or a sequence with a
//!   smaller priority number (`0x00515B20`), and an accepted line cancels that speaker's lines whose
//!   priority number is `>=` its own (`0x00515850`). [`VoManager::cue_line`] and the methods beside it
//!   are that table. [`VoManager::cue`] is a one-line model of it: one line for all speakers, where a
//!   line with priority `<=` the playing line's pre-empts it.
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

/// How many lines the manager's table holds (`0x00585FDF`: `count >= 0x20` refuses a line).
pub const LINE_CAPACITY: usize = 32;
/// How many sequences the manager holds (`0x02489336`).
pub const SEQUENCE_CAPACITY: usize = 32;
/// The sound command's bus word for a voice line (`0x00515907`).
pub const VOICE_BUS: u32 = 5;
/// The name hash of the event that turns a speaker's talking on and off (`0x0051580E`, `0x0051596B`).
pub const TALK_EVENT: u32 = 0xD388_246C;
/// The name hash posted for a stopped line in cinematic mode (`0x00515937`).
pub const CINEMATIC_STOP_EVENT: u32 = 0xE2EC_63DD;
/// The float at `0x00DFDB5C` every voice command and event carries (`-1.0`).
pub const COMMAND_VOLUME: f32 = -1.0;

/// One record of the manager's line table (`+0x20`, 0x20 bytes each).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VoRecord {
    /// `+0x00`: the priority; a smaller number outranks a larger one.
    pub priority: i32,
    /// `+0x04`: the speaker.
    pub speaker: u32,
    /// `+0x08`: the cue's `m2` hash.
    pub cue: u32,
    /// `+0x0C`: the voice the sound engine reports for the line.
    pub voice: u32,
    /// `+0x10`: non-zero when the line has a subtitle.
    pub subtitle: u8,
    /// `+0x18`: the Lua callback reference.
    pub callback: u32,
    /// `+0x1C`: the Lua reference of the callback's argument table.
    pub args: u32,
}

/// One `VO.AddSequence` reservation (`+0x424`, 8 bytes each).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VoSequence {
    /// `+0x00`.
    pub priority: i32,
    /// `+0x04`.
    pub speaker: u32,
}

/// The sound command the manager posts (`0x00446340`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoSoundCommand {
    /// `+0x00`: 0 starts a line, 1 stops it.
    pub kind: u32,
    /// `+0x04`.
    pub speaker: u32,
    /// `+0x14`.
    pub cue: u32,
    /// `+0x18`: 1 on a start, 0 otherwise.
    pub flag: u8,
}

impl VoSoundCommand {
    /// The command's bytes as the exe lays them out: `kind`, speaker, [`VOICE_BUS`], 0,
    /// [`COMMAND_VOLUME`], cue, flag.
    pub fn bytes(&self) -> [u8; 25] {
        let mut b = [0u8; 25];
        let words =
            [self.kind, self.speaker, VOICE_BUS, 0, COMMAND_VOLUME.to_bits(), self.cue];
        for (i, w) in words.iter().enumerate() {
            b[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        b[24] = self.flag;
        b
    }
}

/// The [`TALK_EVENT`] sent to a speaker (`0x004F2280`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoTalkEvent {
    /// `+0x00`.
    pub speaker: u32,
    /// `+0x08`: 1.0 when a line starts, 0.0 when it stops.
    pub value: f32,
}

impl VoTalkEvent {
    /// The event's bytes: speaker, [`TALK_EVENT`], value, [`COMMAND_VOLUME`], 1.
    pub fn bytes(&self) -> [u8; 17] {
        let mut b = [0u8; 17];
        let words = [self.speaker, TALK_EVENT, self.value.to_bits(), COMMAND_VOLUME.to_bits()];
        for (i, w) in words.iter().enumerate() {
            b[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        b[16] = 1;
        b
    }
}

/// The state string a line's callback gets (`0x00515B90`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoState {
    /// `"cancel"` (`0x00BB376C`).
    Cancel,
    /// `"failed"` (`0x00BB3740`): the line was refused.
    Failed,
}

/// The three queues the manager subscribes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoQueue {
    /// `+0x10`: `0x004B2370` / `0x004B23A0`; `0x00515300` cancels every line of each speaker it holds.
    Speakers,
    /// `+0x14`: `0x004B6E30` / `0x004B6E70`; `0x00515300` cancels every line of each speaker it holds.
    Speakers2,
    /// `+0x18`: `0x004F2460` / `0x004F2490`, the sound engine's cue reports.
    Reports,
}

/// What the manager's table reaches outside itself, one method per exe callee.
pub trait VoHost {
    /// `0x00446340`.
    fn sound_command(&mut self, command: &VoSoundCommand);
    /// `0x004F2280`.
    fn talk_event(&mut self, event: &VoTalkEvent);
    /// `0x00515E90`: the post that stands in for [`talk_event`](Self::talk_event) in cinematic mode.
    fn cinematic_post(&mut self, speaker: u32, name: u32, value: u32);
    /// `0x00515C10`: put the line's subtitle up.
    fn show_subtitle(&mut self, index: usize, line: &VoRecord);
    /// The Lua block at `0x0051598D`: clear the subtitle buffer.
    fn clear_subtitle(&mut self);
    /// `0x00515B90`: call the line's Lua callback.
    fn report(&mut self, callback: u32, args: u32, state: VoState);
    /// Subscribe to a queue and return its head handle.
    fn subscribe(&mut self, queue: VoQueue) -> u32;
    /// Leave a queue; the callee updates the head handle.
    fn unsubscribe(&mut self, queue: VoQueue, head: &mut u32);
    /// `0x004CE980`: release what cinematic mode holds at `+0x1C`.
    fn release_cinematic(&mut self, handle: &mut u32);
}

/// One of the manager's two tables: 32 records in place and a count. Removing and clearing move the
/// count and leave the records past it as they were, as the exe does.
#[derive(Clone, Debug, Default)]
pub struct VoTable<T> {
    /// The records, live and past the count.
    pub slots: [T; LINE_CAPACITY],
    /// How many are live, at most 32.
    pub count: usize,
}

impl<T: Copy> std::ops::Deref for VoTable<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.slots[..self.count]
    }
}

impl<T: Copy> VoTable<T> {
    /// Store a record after the live ones. A full table takes nothing; both callers test the count first.
    fn push(&mut self, record: T) {
        if let Some(slot) = self.slots.get_mut(self.count) {
            *slot = record;
            self.count += 1;
        }
    }

    /// Copy the last live record over `index` and drop the count by one. Returns the record that was
    /// at `index`, which the callers have found among the live ones.
    fn swap_remove(&mut self, index: usize) -> T {
        let gone = self[index];
        self.slots[index] = self.slots[self.count - 1];
        self.count -= 1;
        gone
    }
}

/// The VO manager (`DAT_01175dbc`): one arbitrated active line, and the exe's line table.
#[derive(Clone, Debug, Default)]
pub struct VoManager {
    active: Option<VoLine>,
    /// `VO.SetCinematicMode` — ducks non-cinematic categories while a cinematic plays. The exe's byte
    /// at `+0x528`.
    cinematic_mode: bool,
    /// The id the next accepted line gets.
    next_id: u32,
    /// `+0x10`, `+0x14`, `+0x18`: the head handles of the [`VoQueue`]s.
    pub queue_heads: [u32; 3],
    /// `+0x1C`: the handle cinematic mode takes (`0x004CE950`).
    pub cinematic_handle: u32,
    /// `+0x20`, counted at `+0x420`: the lines, at most [`LINE_CAPACITY`].
    pub lines: VoTable<VoRecord>,
    /// `+0x424`, counted at `+0x524`: the sequences, at most [`SEQUENCE_CAPACITY`].
    pub sequences: VoTable<VoSequence>,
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

    /// `0x00515AF0` (body `0x0048D940`): the first line of `speaker` whose cue is `cue`; a `cue` of 0
    /// takes any line of the speaker.
    pub fn find_line(&self, speaker: u32, cue: u32) -> Option<usize> {
        self.lines.iter().position(|l| l.speaker == speaker && (cue == 0 || l.cue == cue))
    }

    /// `0x00515B20`: whether a line of `priority` may start for `speaker`. In cinematic mode only
    /// priority 0 may. Otherwise it may not while the speaker has a sequence or a line with a smaller
    /// priority number.
    pub fn can_start_line(&self, priority: i32, speaker: u32) -> bool {
        if self.cinematic_mode && priority != 0 {
            return false;
        }
        !self.sequences.iter().any(|s| s.speaker == speaker && s.priority < priority)
            && !self.lines.iter().any(|l| l.speaker == speaker && l.priority < priority)
    }

    /// `0x00515710`: subscribe to the three queues and clear the cinematic handle.
    pub fn subscribe_queues(&mut self, host: &mut impl VoHost) {
        self.queue_heads[0] = host.subscribe(VoQueue::Speakers);
        self.queue_heads[1] = host.subscribe(VoQueue::Speakers2);
        self.queue_heads[2] = host.subscribe(VoQueue::Reports);
        self.cinematic_handle = 0;
    }

    /// `0x00515740`: leave the three queues and, in cinematic mode, leave the mode.
    pub fn unsubscribe_queues(&mut self, host: &mut impl VoHost) {
        host.unsubscribe(VoQueue::Speakers, &mut self.queue_heads[0]);
        host.unsubscribe(VoQueue::Speakers2, &mut self.queue_heads[1]);
        host.unsubscribe(VoQueue::Reports, &mut self.queue_heads[2]);
        self.leave_cinematic(host);
    }

    /// `0x00515780`: leave cinematic mode and drop every sequence and line. No callback runs and no
    /// sound command is posted.
    pub fn reset_lines(&mut self, host: &mut impl VoHost) {
        self.leave_cinematic(host);
        self.sequences.count = 0;
        self.lines.count = 0;
    }

    fn leave_cinematic(&mut self, host: &mut impl VoHost) {
        if self.cinematic_mode {
            self.cinematic_mode = false;
            host.release_cinematic(&mut self.cinematic_handle);
            self.cinematic_handle = 0;
        }
    }

    /// `0x005157B0`: the line at `index` has its voice. Its speaker starts talking (in cinematic mode
    /// the post carries the cue and the voice instead), and its subtitle goes up. `0x00515300` passes
    /// only an index it found; the port does nothing for any other.
    pub fn line_started(&self, index: usize, host: &mut impl VoHost) {
        let Some(line) = self.lines.get(index) else { return };
        if self.cinematic_mode {
            host.cinematic_post(line.speaker, line.cue, line.voice);
        } else if line.speaker != 0 {
            host.talk_event(&VoTalkEvent { speaker: line.speaker, value: 1.0 });
        }
        if line.subtitle != 0 {
            host.show_subtitle(index, line);
        }
    }

    /// `0x005158C0`: silence the line at `index`: a stop command, the speaker stops talking, and its
    /// subtitle is cleared. The record stays in the table.
    pub fn stop_line(&self, index: i32, host: &mut impl VoHost) {
        let Some(line) = usize::try_from(index).ok().and_then(|i| self.lines.get(i)) else { return };
        host.sound_command(&VoSoundCommand { kind: 1, speaker: line.speaker, cue: line.cue, flag: 0 });
        if self.cinematic_mode {
            host.cinematic_post(line.speaker, CINEMATIC_STOP_EVENT, 0);
        } else if line.speaker != 0 {
            host.talk_event(&VoTalkEvent { speaker: line.speaker, value: 0.0 });
        }
        if line.subtitle != 0 {
            host.clear_subtitle();
        }
    }

    /// `0x005150D0`: stop and remove every line [`find_line`](Self::find_line) matches, each reporting
    /// `"cancel"`. The last line takes a removed line's place. Returns true, match or none.
    pub fn cancel_lines(&mut self, speaker: u32, cue: u32, host: &mut impl VoHost) -> bool {
        while let Some(i) = self.find_line(speaker, cue) {
            self.stop_line(i as i32, host);
            let gone = self.lines.swap_remove(i);
            host.report(gone.callback, gone.args, VoState::Cancel);
        }
        true
    }

    /// `0x005151A0` (body `0x00656CC0`): stop and remove every line, last first, each reporting
    /// `"cancel"`. The sequences stay. Returns true.
    pub fn cancel_all_lines(&mut self, host: &mut impl VoHost) -> bool {
        while let Some(&gone) = self.lines.last() {
            self.stop_line(self.lines.count as i32 - 1, host);
            self.lines.count -= 1;
            host.report(gone.callback, gone.args, VoState::Cancel);
        }
        true
    }

    /// `0x00515850` (body `0x005A0200`): collect the cues of `speaker`'s lines whose priority number
    /// is `>=` `priority`, then [`cancel_lines`](Self::cancel_lines) each. A collected cue cancels
    /// every line of the speaker with that cue, whatever its priority.
    pub fn cut_lines(&mut self, speaker: u32, priority: i32, host: &mut impl VoHost) {
        let cues: Vec<u32> = self
            .lines
            .iter()
            .filter(|l| l.speaker == speaker && l.priority >= priority)
            .map(|l| l.cue)
            .collect();
        for cue in cues {
            self.cancel_lines(speaker, cue, host);
        }
    }

    /// `VO.AddSequence` (`0x00515630`, body `0x02489330`): refused when the table is full or the
    /// speaker has a sequence with a larger priority number. Otherwise it cuts the speaker's lines as
    /// a line of `priority` would and records the sequence.
    pub fn add_sequence(&mut self, priority: i32, speaker: u32, host: &mut impl VoHost) -> bool {
        if self.sequences.len() >= SEQUENCE_CAPACITY
            || self.sequences.iter().any(|s| s.speaker == speaker && s.priority > priority)
        {
            return false;
        }
        self.cut_lines(speaker, priority, host);
        self.sequences.push(VoSequence { priority, speaker });
        true
    }

    /// `VO.RemoveSequence` (`0x005156A0`, body `0x004C1560`): remove the first sequence with this
    /// priority and speaker; the last takes its place. False when there is none.
    pub fn remove_sequence(&mut self, priority: i32, speaker: u32) -> bool {
        let wanted = VoSequence { priority, speaker };
        match self.sequences.iter().position(|s| *s == wanted) {
            Some(i) => {
                self.sequences.swap_remove(i);
                true
            }
            None => false,
        }
    }

    /// `0x00515000` (body `0x00585FDF`): `VO.Cue` on the table. A line that does not fit or may not
    /// start reports `"failed"` at once. Otherwise it cuts the speaker's lines, takes the next record
    /// and posts its start command. `line.voice` is 0 until the sound engine reports one.
    pub fn cue_line(&mut self, line: VoRecord, host: &mut impl VoHost) -> bool {
        if self.lines.len() >= LINE_CAPACITY || !self.can_start_line(line.priority, line.speaker) {
            host.report(line.callback, line.args, VoState::Failed);
            return false;
        }
        self.cut_lines(line.speaker, line.priority, host);
        self.lines.push(VoRecord { voice: 0, ..line });
        host.sound_command(&VoSoundCommand { kind: 0, speaker: line.speaker, cue: line.cue, flag: 1 });
        true
    }
}
