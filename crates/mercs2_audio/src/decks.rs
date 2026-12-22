//! The music decks: the Pal machine `DAT_011763F8` that plays and crossfades the music cues.
//!
//! [`crate::music`] decides which cue should play; this machine plays it. The machine `M` holds three
//! decks of 0x28 bytes: two that crossfade (`M+0x00`, `M+0x28`) and one for a cue laid over them
//! (`M+0x64`, the `pause` state's). A deck's state (`+0xC`):
//!
//! | State | Update (`0x0082DB30`, table `0x0082DC90`) |
//! |---|---|
//! | 0 playing | nothing |
//! | 1 idle | release what is left and clear (`0x0082DD10`) |
//! | 2 fading in | level `(1 / length) · timer`; at `length` it plays |
//! | 3 fading out | level `(-1 / length) · timer + 1`; at `length` it stops and idles (`0x0082DAF0`) |
//! | 4 held | nothing: its cue is made but waits for the other deck |
//! | 5 leaving | waits for its cue's exit position, then lets the held deck in and fades out |
//!
//! Every update first asks whether the deck's cue still plays (`0x0082EA40`). If not, a leaving deck
//! lets the held one in and the deck idles. A deck with no cue fails that test, so an idle deck never
//! reaches its own state-1 branch: the fade length stays the 1.5 s of `0x0082D5E0`, and the 0.5 s of
//! `0x0082DD10` applies only after the marker tables were unloaded (`0x0082D6B0`).
//!
//! A transition's fade values from the MusicTransitions table (`0x0082DE20`, or 5.0 / 0.2 with no
//! record) are computed into two locals `0x0082D7A0` never reads, so that table changes nothing here.

use crate::engine::CueHandle;
use crate::select::PalRng;

/// A deck's fade length at start-up (`0x00B9C650`, written by `0x0082D5E0`).
pub const DECK_LENGTH: f32 = 1.5;
/// A deck's fade length once `0x0082DD10` cleared it (`0x00BBB99C`).
pub const DECK_LENGTH_CLEARED: f32 = 0.5;
/// How far into its cue a leaving deck with exit position 0 may be and still leave (`0x00BEB4D0`).
pub const EXIT_AT_START: f32 = f32::from_bits(0x3D8F_5C29);

/// What the decks do to cues: the Pal calls `0x0082D7A0` and `0x0082DB30` make, by cue handle.
pub trait MusicCues {
    /// `0x0082E960`: make a cue without playing it. `None` when the cue cannot start.
    fn start_held(&mut self, cue: u32) -> Option<CueHandle>;
    /// `0x0082EB80` (→ `0x008354E0`): play a held cue.
    fn release(&mut self, handle: CueHandle);
    /// `0x0082EA40`: whether the cue is held or playing.
    fn is_playing(&self, handle: CueHandle) -> bool;
    /// `0x0082EAC0`: the play position of the cue's wave, in seconds.
    fn position(&self, handle: CueHandle) -> f32;
    /// `0x0082EB40`: where a held cue starts, in seconds.
    fn seek(&mut self, handle: CueHandle, seconds: f32);
    /// `0x0082F230`: the cue's level (`+0x158`), clamped to `[0, 1]`.
    fn set_level(&mut self, handle: CueHandle, level: f32);
    /// `0x0082EBC0`: hold or resume a playing cue.
    fn set_paused(&mut self, handle: CueHandle, paused: bool);
    /// `0x0082EC00` and `0x0082EA80`: stop the cue.
    fn stop(&mut self, handle: CueHandle);
}

/// A deck's state (`+0xC`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeckState {
    Playing = 0,
    Idle = 1,
    FadingIn = 2,
    FadingOut = 3,
    Held = 4,
    Leaving = 5,
}

/// One deck (0x28 bytes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Deck {
    /// `+0x00`: the cue's handle, `None` for the exe's −1.
    pub handle: Option<CueHandle>,
    /// `+0x04`: the cue hash, `None` for the exe's −1.
    pub cue: Option<u32>,
    /// `+0x08`: the group id the deck's cues start under; 0 until the first start asks the singleton at `0x019C6170`.
    pub group: u32,
    /// `+0x0C`.
    pub state: DeckState,
    /// `+0x10`: seconds into the fade.
    pub timer: f32,
    /// `+0x14`: the fade length.
    pub length: f32,
    /// `+0x18`: the cue position a leaving deck waits for.
    pub exit: f32,
    /// `+0x1C`: the position a held deck's cue starts at.
    pub entry: f32,
    /// `+0x20`: the cue's position when the deck began to leave.
    pub left_at: f32,
    /// `+0x24`: the held deck a leaving one lets in.
    pub link: Option<usize>,
}

impl Deck {
    const fn new() -> Deck {
        Deck {
            handle: None,
            cue: None,
            group: 0,
            state: DeckState::Idle,
            timer: 0.0,
            length: DECK_LENGTH,
            exit: 0.0,
            entry: 0.0,
            left_at: 0.0,
            link: None,
        }
    }

    /// `0x0082DA60`: make `cue` on the deck without playing it. The deck's group id is taken from the singleton at
    /// `0x019C6170` (vtable `+0xC`) when it has none and passed to the cue start `0x0082E960` with the cue; the port's
    /// start takes the cue alone, and has no singleton, so the id stays 0. The deck then holds the start's handle
    /// and the cue.
    pub fn start_cue(&mut self, cue: u32, cues: &mut dyn MusicCues) {
        if self.group == 0 {
            println!("[unported] 0x019C6170 group id of the deck's first cue");
        }
        self.handle = cues.start_held(cue);
        self.cue = Some(cue);
    }
}

/// What [`Decks::transition_plan`] reads: the leaving cue's play position and the exit and entry positions of the
/// transition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransitionPlan {
    /// `0x0082EAC0`'s answer for the leaving deck's cue.
    pub position: f32,
    /// The position the leaving cue is let go at (`0x0082D970`'s sixth argument).
    pub exit: f32,
    /// Where the new cue starts (`0x0082D970`'s seventh argument).
    pub entry: f32,
}

/// One cue of the MusicMarkers table.
#[derive(Clone, Debug, PartialEq)]
pub struct CueMarkers {
    /// The cue hash (`+0x00`).
    pub cue: u32,
    /// Where the cue may start, seconds (`+0x0C`, `+0x04` of them, time at `+8` of 12 bytes).
    pub entries: Vec<f32>,
    /// Where it may be left, seconds in order (`+0x10`, `+0x08` of them, time at `+8` of 12 bytes).
    pub exits: Vec<f32>,
}

/// The MusicMarkers table (type `0xE8DF4D87`), as `0x0082DF90`, `0x0082E140` and `0x0082DD90` read it:
/// `+0x04` the cue count, `+0x0C` the offset of one `u32` offset per cue, from the base at `+0x08`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MusicMarkers {
    pub cues: Vec<CueMarkers>,
}

impl MusicMarkers {
    /// Parse a table's `data` body.
    pub fn parse(b: &[u8]) -> Result<MusicMarkers, String> {
        let word = |at: usize| -> Result<u32, String> {
            let s = b.get(at..at + 4).ok_or_else(|| format!("musicmarkers: a read at 0x{at:X} passes the end (0x{:X})", b.len()))?;
            Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        };
        let offset = |at: usize| word(at).map(|v| v as usize);
        let (count, base, offsets) = (offset(4)?, offset(8)?, offset(0xC)?);
        let mut cues = Vec::new();
        for i in 0..count {
            let e = base + offset(offsets + i * 4)?;
            let times = |list: usize, n: usize| -> Result<Vec<f32>, String> {
                (0..n).map(|k| word(e + list + k * 12 + 8).map(f32::from_bits)).collect()
            };
            cues.push(CueMarkers {
                cue: word(e)?,
                entries: times(offset(e + 0xC)?, offset(e + 4)?)?,
                exits: times(offset(e + 0x10)?, offset(e + 8)?)?,
            });
        }
        Ok(MusicMarkers { cues })
    }

    /// `0x0082DF90`: the end of the marker span `position` is in.
    pub fn exit_after(&self, cue: u32, position: f32) -> Option<f32> {
        let spans = self.cues.iter().filter(|c| c.cue == cue).flat_map(|c| c.exits.windows(2));
        spans.filter(|s| position <= s[1] && s[0] <= position).map(|s| s[1]).next()
    }

    /// `0x0082DDC0`: how many entry positions the first record whose cue hash is `cue` holds (`+0x04` of the record); 0
    /// when no record has the hash.
    pub fn entry_count(&self, cue: u32) -> u32 {
        self.cues.iter().find(|c| c.cue == cue).map_or(0, |c| c.entries.len() as u32)
    }

    /// `0x0082E140`: one of the cue's entry positions, drawn from the Pal generator.
    pub fn entry(&self, cue: u32, rng: &mut PalRng) -> Option<f32> {
        let entries = &self.cues.iter().find(|c| c.cue == cue)?.entries;
        if entries.is_empty() {
            return None;
        }
        Some(entries[rng.next_draw() as usize % entries.len()])
    }
}

/// `M+0x50`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Clock {
    Stopped,
    Running,
    Paused,
}

/// The deck machine.
#[derive(Clone, Debug)]
pub struct Decks {
    decks: [Deck; 3],
    clock: Clock,
    /// `M+0x58`; `M+0x60` is set while the tables are attached.
    markers: Option<MusicMarkers>,
    /// `M+0x61`: the first transition plays its cue at once.
    first: bool,
    /// `M+0x62`: a transition is in progress.
    busy: bool,
}

/// The index of the deck laid over the two that crossfade.
const OVERLAY: usize = 2;

impl Default for Decks {
    /// `0x0082D5E0`.
    fn default() -> Decks {
        Decks { decks: [Deck::new(); 3], clock: Clock::Stopped, markers: None, first: true, busy: false }
    }
}

impl Decks {
    /// The three decks.
    pub fn decks(&self) -> &[Deck; 3] {
        &self.decks
    }

    /// `M+0x60`: whether the tables are attached. Nothing plays before.
    pub fn enabled(&self) -> bool {
        self.markers.is_some()
    }

    /// `M+0x62`: whether a transition is in progress.
    pub fn busy(&self) -> bool {
        self.busy
    }

    /// Whether either crossfading deck is in use (`0x006004A0`).
    pub fn in_use(&self) -> bool {
        self.decks[..OVERLAY].iter().any(|d| d.state != DeckState::Idle)
    }

    /// `0x00607C50`: both music tables are in memory.
    pub fn attach(&mut self, markers: MusicMarkers) {
        self.markers = Some(markers);
        self.clock = Clock::Running;
    }

    /// `0x0082D6B0`: the tables leave memory; every deck is cleared.
    pub fn detach(&mut self, cues: &mut dyn MusicCues) {
        self.markers = None;
        for i in 0..self.decks.len() {
            self.clear(i, cues);
        }
    }

    /// `0x0082D920`: the cue playing or about to, 0 for none.
    pub fn current_cue(&self) -> u32 {
        use DeckState::{FadingIn, Held, Playing};
        let live = self.decks.iter().find(|d| matches!(d.state, Playing | FadingIn | Held));
        live.map_or(0, |d| d.cue.unwrap_or(u32::MAX))
    }

    /// Test-only: set deck `i`'s state and cue hash (`None` for the exe's -1), so the vectors of `0x0082D920` reach
    /// [`Decks::current_cue`] with the exe's deck words.
    #[doc(hidden)]
    pub fn set_deck_for_test(&mut self, i: usize, state: DeckState, cue: Option<u32>) {
        self.decks[i].state = state;
        self.decks[i].cue = cue;
    }

    /// `0x0082D7A0`: give `cue` to the idle deck and send the other one out. `at_once` leaves at the
    /// current position instead of the next marker. Nothing happens before the tables are attached or
    /// while neither deck is idle. Returns the deck that took the cue.
    pub fn transition(&mut self, cue: u32, at_once: bool, cues: &mut dyn MusicCues, rng: &mut PalRng) -> Option<usize> {
        let markers = self.markers.as_ref()?;
        let new = self.decks[..OVERLAY].iter().position(|d| d.state == DeckState::Idle)?;
        let old = 1 - new;

        let plan = Decks::transition_plan(markers, &self.decks[old], cue, at_once, &*cues, rng);
        let (position, entry) = (plan.position, plan.entry);
        let leaving = &mut self.decks[old];
        leaving.exit = plan.exit;
        leaving.left_at = position;
        leaving.state = DeckState::Leaving;
        leaving.link = Some(new);

        let held = &mut self.decks[new];
        held.start_cue(cue, cues);
        held.entry = entry;
        held.state = DeckState::Held;
        if self.first {
            self.let_in(new, cues);
            self.first = false;
        }
        self.busy = true;
        Some(new)
    }

    /// `0x0082D970`: what a transition reads before it changes a deck. `old` is the deck that leaves (the exe's
    /// `esi`), `cue` the cue that comes in. The leaving cue's play position (`0x0082EAC0`, 0 when the deck has no
    /// cue) picks the end of its marker span (`0x0082DF90`); the exit is that end, or the position itself when
    /// `at_once` or no span holds it. The new cue's entry is one of its marked positions drawn from the Pal
    /// generator (`0x0082E140`), 0 when it has none. The exe also looks up the transition's two fade values
    /// (`0x0082DE20`: the MusicTransitions record, or the constants at `0x00B9B700` / `0x00B9854C`) and stores them
    /// in two out words that `0x0082D7A0` never reads; the port has no MusicTransitions table, so they are not
    /// computed.
    pub fn transition_plan(markers: &MusicMarkers, old: &Deck, cue: u32, at_once: bool, cues: &dyn MusicCues, rng: &mut PalRng) -> TransitionPlan {
        let position = old.handle.map_or(0.0, |h| cues.position(h));
        let marked = old.cue.and_then(|c| markers.exit_after(c, position));
        let entry = markers.entry(cue, rng).unwrap_or(0.0);
        println!("[unported] 0x0082DE20 transition fade values");
        TransitionPlan { position, exit: marked.filter(|_| !at_once).unwrap_or(position), entry }
    }

    /// `0x0082D880`: play `cue` on the overlay deck, or stop it.
    pub fn overlay(&mut self, cue: Option<u32>, cues: &mut dyn MusicCues) {
        match cue {
            Some(cue) => {
                let deck = &mut self.decks[OVERLAY];
                deck.start_cue(cue, cues);
                deck.entry = 0.0;
                deck.state = DeckState::Held;
                self.let_in(OVERLAY, cues);
            }
            None => self.stop(OVERLAY, cues),
        }
    }

    /// `0x006004D0`: hold or resume the two crossfading decks.
    pub fn set_paused(&mut self, paused: bool, cues: &mut dyn MusicCues) {
        for h in self.decks[..OVERLAY].iter().filter_map(|d| d.handle) {
            cues.set_paused(h, paused);
        }
        self.clock = if paused { Clock::Paused } else { Clock::Running };
    }

    /// `0x0082D6E0`: one frame. The overlay runs always, the crossfading decks while not paused; the
    /// transition is over once both are playing or idle and one has just become so.
    pub fn update(&mut self, dt: f32, cues: &mut dyn MusicCues) {
        if !self.enabled() {
            return;
        }
        self.update_deck(OVERLAY, dt, cues);
        if self.clock != Clock::Running {
            return;
        }
        let states = |d: &[Deck; 3]| [d[0].state, d[1].state];
        let before = states(&self.decks);
        self.update_deck(0, dt, cues);
        self.update_deck(1, dt, cues);
        let after = states(&self.decks);
        let settled = after.iter().all(|s| matches!(s, DeckState::Playing | DeckState::Idle));
        if settled && after != before {
            self.busy = false;
        }
    }

    /// `0x0082DB30`.
    fn update_deck(&mut self, i: usize, dt: f32, cues: &mut dyn MusicCues) {
        let Some(handle) = self.decks[i].handle.filter(|h| cues.is_playing(*h)) else {
            if self.decks[i].state == DeckState::Leaving {
                self.hand_over(i, cues);
            }
            self.decks[i].state = DeckState::Idle;
            return;
        };
        let deck = &mut self.decks[i];
        match deck.state {
            DeckState::Playing | DeckState::Held => {}
            DeckState::Idle => self.clear(i, cues),
            DeckState::FadingIn => {
                deck.timer += dt;
                cues.set_level(handle, (1.0 / deck.length) * deck.timer);
                if deck.timer >= deck.length {
                    deck.state = DeckState::Playing;
                    deck.timer = 0.0;
                    deck.link = None;
                }
            }
            DeckState::FadingOut => {
                deck.timer += dt;
                cues.set_level(handle, (-1.0 / deck.length) * deck.timer + 1.0);
                if deck.timer >= deck.length {
                    self.stop(i, cues);
                }
            }
            DeckState::Leaving => {
                let position = cues.position(handle);
                if deck.left_at > deck.exit {
                    // The exit lies before the position it left at: wait for the cue to loop round.
                    if deck.exit >= position {
                        deck.left_at = 0.0;
                    }
                    return;
                }
                let due = if deck.exit == 0.0 { EXIT_AT_START >= position } else { position >= deck.exit };
                if due {
                    self.hand_over(i, cues);
                    self.decks[i].state = DeckState::FadingOut;
                }
            }
        }
    }

    /// `0x0082DCB0`: let in the deck a leaving one is linked to.
    fn hand_over(&mut self, i: usize, cues: &mut dyn MusicCues) {
        if let Some(link) = self.decks[i].link.take() {
            self.let_in(link, cues);
        }
    }

    /// `0x0082DAC0`: play a deck's held cue from its entry, silent, and fade it in.
    fn let_in(&mut self, i: usize, cues: &mut dyn MusicCues) {
        let deck = &mut self.decks[i];
        if let Some(h) = deck.handle {
            cues.seek(h, deck.entry);
            cues.set_level(h, 0.0);
            cues.release(h);
            if deck.state == DeckState::Held {
                println!("[music] deck {i} plays cue 0x{:08X} from {} s", deck.cue.unwrap_or(0), deck.entry);
            }
        }
        deck.state = DeckState::FadingIn;
    }

    /// `0x0082DAF0`: stop a deck's cue and idle it.
    fn stop(&mut self, i: usize, cues: &mut dyn MusicCues) {
        let deck = &mut self.decks[i];
        if let Some(h) = deck.handle.take() {
            cues.stop(h);
        }
        deck.cue = None;
        deck.state = DeckState::Idle;
        deck.timer = 0.0;
    }

    /// `0x0082DD10`: stop what is left on a deck and reset its fade, leaving its state.
    fn clear(&mut self, i: usize, cues: &mut dyn MusicCues) {
        let deck = &mut self.decks[i];
        if let Some(h) = deck.handle.take() {
            cues.stop(h);
        }
        deck.cue = None;
        deck.timer = 0.0;
        deck.length = DECK_LENGTH_CLEARED;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Cues that play until told otherwise, with the calls made on them.
    #[derive(Default)]
    struct Fake {
        next: u32,
        playing: BTreeMap<u32, bool>,
        position: BTreeMap<u32, f32>,
        level: BTreeMap<u32, f32>,
        log: Vec<String>,
    }

    impl MusicCues for Fake {
        fn start_held(&mut self, cue: u32) -> Option<CueHandle> {
            if cue == 0 {
                return None;
            }
            self.next += 1;
            self.playing.insert(self.next, true);
            self.log.push(format!("hold {cue} as {}", self.next));
            Some(CueHandle(self.next))
        }
        fn release(&mut self, h: CueHandle) {
            self.log.push(format!("play {}", h.0));
        }
        fn is_playing(&self, h: CueHandle) -> bool {
            self.playing[&h.0]
        }
        fn position(&self, h: CueHandle) -> f32 {
            self.position.get(&h.0).copied().unwrap_or(0.0)
        }
        fn seek(&mut self, h: CueHandle, seconds: f32) {
            self.log.push(format!("seek {} {seconds}", h.0));
        }
        fn set_level(&mut self, h: CueHandle, level: f32) {
            self.level.insert(h.0, level);
        }
        fn set_paused(&mut self, h: CueHandle, paused: bool) {
            self.log.push(format!("pause {} {paused}", h.0));
        }
        fn stop(&mut self, h: CueHandle) {
            self.playing.insert(h.0, false);
            self.log.push(format!("stop {}", h.0));
        }
    }

    const A: u32 = 0xA;
    const B: u32 = 0xB;

    fn ready() -> (Decks, Fake, PalRng) {
        let mut d = Decks::default();
        d.attach(MusicMarkers::default());
        (d, Fake::default(), PalRng::new(1))
    }

    /// Deck 0 playing cue A.
    fn playing_a() -> (Decks, Fake, PalRng) {
        let (mut d, mut c, mut rng) = ready();
        assert_eq!(d.transition(A, false, &mut c, &mut rng), Some(0));
        for _ in 0..3 {
            d.update(0.5, &mut c);
        }
        assert_eq!(d.decks()[0].state, DeckState::Playing);
        c.log.clear();
        (d, c, rng)
    }

    #[test]
    fn nothing_plays_before_the_tables_are_attached() {
        let mut d = Decks::default();
        assert_eq!(d.transition(A, false, &mut Fake::default(), &mut PalRng::new(1)), None);
        assert!(!d.busy());
        assert_eq!(d.current_cue(), 0);
    }

    /// The first cue plays at once and fades in over 1.5 s by the exe's arithmetic; the transition ends
    /// with the fade.
    #[test]
    fn the_first_cue_fades_in_over_a_second_and_a_half() {
        let (mut d, mut c, mut rng) = ready();
        assert_eq!(d.transition(A, false, &mut c, &mut rng), Some(0));
        assert_eq!(c.log, ["hold 10 as 1", "seek 1 0", "play 1"]);
        assert_eq!(c.level[&1], 0.0);
        assert_eq!((d.decks()[0].state, d.decks()[1].state), (DeckState::FadingIn, DeckState::Leaving));
        assert_eq!(d.current_cue(), A);

        // The other deck never had a cue: it lets the linked deck in again and idles.
        d.update(0.5, &mut c);
        assert_eq!(d.decks()[1].state, DeckState::Idle);
        assert_eq!(d.decks()[1].length, DECK_LENGTH);
        assert_eq!(c.level[&1], 0.0);
        assert!(d.busy());
        d.update(0.5, &mut c);
        assert_eq!(c.level[&1], (1.0f32 / 1.5) * 1.0);
        d.update(0.5, &mut c);
        assert_eq!(c.level[&1], (1.0f32 / 1.5) * 1.5);
        assert_eq!(d.decks()[0].state, DeckState::Playing);
        assert!(!d.busy());
    }

    /// A later cue is held until the playing deck passes its exit, then both fade together.
    #[test]
    fn a_second_cue_waits_for_the_first_to_leave_and_they_crossfade() {
        let (mut d, mut c, mut rng) = playing_a();
        c.position.insert(1, 8.0);
        assert_eq!(d.transition(B, false, &mut c, &mut rng), Some(1));
        assert_eq!(c.log, ["hold 11 as 2"]);
        assert_eq!((d.decks()[0].exit, d.decks()[0].left_at), (8.0, 8.0));
        assert_eq!(d.current_cue(), B);

        c.position.insert(1, 8.5);
        d.update(0.5, &mut c);
        assert_eq!(c.log, ["hold 11 as 2", "seek 2 0", "play 2"]);
        assert_eq!((d.decks()[0].state, d.decks()[1].state), (DeckState::FadingOut, DeckState::FadingIn));
        d.update(0.5, &mut c);
        assert_eq!(c.level[&1], (-1.0f32 / 1.5) * 0.5 + 1.0);
        d.update(0.5, &mut c);
        d.update(0.5, &mut c);
        assert_eq!(c.log.last().unwrap(), "stop 1");
        assert_eq!((d.decks()[0].state, d.decks()[1].state), (DeckState::Idle, DeckState::Playing));
        assert!(!d.busy());
    }

    /// Both decks in use: the request is dropped.
    #[test]
    fn a_third_cue_during_a_crossfade_is_dropped() {
        let (mut d, mut c, mut rng) = playing_a();
        d.transition(B, false, &mut c, &mut rng).unwrap();
        assert_eq!(d.transition(0xC, false, &mut c, &mut rng), None);
        assert_eq!(d.current_cue(), B);
    }

    /// A cue that ends while its deck is leaving lets the next one in.
    #[test]
    fn a_leaving_cue_that_ends_lets_the_next_in() {
        let (mut d, mut c, mut rng) = playing_a();
        c.position.insert(1, 8.0);
        d.transition(B, false, &mut c, &mut rng).unwrap();
        c.playing.insert(1, false);
        d.update(0.5, &mut c);
        assert_eq!(d.decks()[0].state, DeckState::Idle);
        assert_eq!(c.log.last().unwrap(), "play 2");
    }

    /// A marked cue leaves at the end of its span unless told to leave at once, and the new cue starts
    /// at its marked entry.
    #[test]
    fn markers_set_the_exit_and_the_entry() {
        let markers = MusicMarkers {
            cues: vec![
                CueMarkers { cue: A, entries: vec![], exits: vec![0.0, 4.0, 12.0] },
                CueMarkers { cue: B, entries: vec![2.5], exits: vec![] },
            ],
        };
        for (at_once, exit) in [(false, 12.0), (true, 5.0)] {
            let (mut d, mut c, mut rng) = playing_a();
            d.attach(markers.clone());
            c.position.insert(1, 5.0);
            d.transition(B, at_once, &mut c, &mut rng).unwrap();
            assert_eq!(d.decks()[0].exit, exit);
            assert_eq!(d.decks()[1].entry, 2.5);
            c.position.insert(1, 11.0);
            d.update(0.5, &mut c);
            assert_eq!(d.decks()[0].state == DeckState::FadingOut, at_once);
            c.position.insert(1, 12.0);
            d.update(0.5, &mut c);
            assert_eq!(d.decks()[0].state, DeckState::FadingOut);
            assert!(c.log.contains(&"seek 2 2.5".to_string()));
        }
    }

    /// Pausing holds the crossfading decks' cues and their fades; the overlay plays on.
    #[test]
    fn a_pause_holds_the_two_decks_and_not_the_overlay() {
        let (mut d, mut c, _) = playing_a();
        d.set_paused(true, &mut c);
        d.overlay(Some(B), &mut c);
        assert_eq!(c.log, ["pause 1 true", "hold 11 as 2", "seek 2 0", "play 2"]);
        d.update(0.75, &mut c);
        assert_eq!(c.level[&2], (1.0f32 / 1.5) * 0.75);
        d.overlay(None, &mut c);
        d.set_paused(false, &mut c);
        assert_eq!(c.log[4..], ["stop 2".to_string(), "pause 1 false".to_string()]);
        assert_eq!(d.current_cue(), A);
    }

    /// The table layout the exe's three readers walk.
    #[test]
    fn a_marker_table_parses() {
        let mut b: Vec<u32> = vec![0, 1, 0x14, 0x10, 0];
        // The cue's record at 0x14: hash, 1 entry, 2 exits, offsets of the two lists.
        b.extend([A, 1, 2, 0x14, 0x20]);
        b.extend([7, 0, 1.5f32.to_bits()]);
        b.extend([1, 0, 0.0f32.to_bits(), 2, 0, 9.25f32.to_bits()]);
        let body: Vec<u8> = b.iter().flat_map(|w| w.to_le_bytes()).collect();
        let m = MusicMarkers::parse(&body).unwrap();
        assert_eq!(m.cues, [CueMarkers { cue: A, entries: vec![1.5], exits: vec![0.0, 9.25] }]);
        assert!(MusicMarkers::parse(&body[..body.len() - 1]).is_err());
    }
}
