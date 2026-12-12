//! The sound translator (`FUN_005FDA10`): engine events become cues started and stopped on objects.
//!
//! The exe's master sound update (`0x005FAA30`) runs, in order, the bank tick (`FUN_00601DD0`), the music, the
//! translator over its 14 event queues, then the consumer `FUN_005FD5F0`. A handler names no cue. It posts
//! `{order, object, category, SoundEffect word 0, action, third key}` (`FUN_00423AC0`), and the consumer looks the
//! cue up in the `Sounds` tables ([`SoundTables::cue`]) and starts or stops it on the object (`FUN_005FD760`).
//!
//! Ported: the weapon event queue `0x01271990` (handler `FUN_005FEF40`) and the orders it posts, start and stop. The
//! other queues and the orders 2 to 4 (toggle pause, stop all, stop the endless) are not.
//!
//! Where the PC body is SecuROM VM code the Xbox 360 build's is the source, and its address is given as `X360`.

use crate::audio::banks::{OWNER_WEAPON, TYPE_SOUNDBANK, TYPE_WAVEBANK};
use crate::audio::{AudioEngine, CueHandle};
use crate::combat::firing::{EVENT_DRY_FIRE, EVENT_FIRED, EVENT_TRIGGER_PRESSED, EVENT_TRIGGER_RELEASED};
use crate::combat::inventory::{EVENT_GIVEN, EVENT_READIED};
use crate::combat::stats::SoundEffectRow;
use mercs2_core::glam::Vec3;
use mercs2_core::random::Lcg;
use mercs2_formats::sound_table::{SoundTables, SHOT_VARIANTS};

/// The third key of an action that takes none.
const NO_PARAM: u32 = 0x27DE_7135;
/// The tables' "no sound" cue, which `FUN_005FD760` drops (`0x005FD797`).
const NO_SOUND: u32 = 0xBA71_C11C;
/// Messages the queue `0x01228CB0` holds; a full one drops the post (`FUN_00423AC0`).
const MESSAGES: usize = 0x200;

/// The weapon event whose action is [`ACTION_BFBD4CAB`] (`0x005FEFC5`). The port posts none.
const EVENT_BFBD4CAB: u32 = 0xBFBD_4CAB;

/// Actions, the tables' second column. Their names are not known.
const ACTION_BFBD4CAB: u32 = 0x19C3_1860;
const ACTION_GIVEN: u32 = 0xA639_AF36;
const ACTION_DRY_FIRE: u32 = 0x6EEA_9C0F;
const ACTION_SHOT: u32 = 0x3842_7A98;
const ACTION_OWN_SHOT: u32 = 0x8F87_F89C;
const ACTION_OWN_SHOT_REGION: u32 = 0x4504_59D9;
const ACTION_OWN_SHOT_GROUND: u32 = 0x134B_D12F;
const ACTION_HELD: u32 = 0x9987_DA7E;
const ACTION_OWN_HELD: u32 = 0xA670_3286;
const ACTION_OWN_RELEASE_REGION: u32 = 0x0428_32FB;
const ACTION_OWN_RELEASE_GROUND: u32 = 0x64F9_3D5F;

/// What the translator reads from the game.
pub trait SoundSource {
    /// The local player's character (`[[0x015386C0]]`, written by `FUN_00608AA0`); 0 for none.
    fn character(&self) -> u32;
    /// A weapon's owner: RuntimeWeapon `0x017BEC08` `+0x18`, else RuntimeOwnerGuid `0x017BF158`, else 0 (`0x005FEF5E`).
    fn weapon_owner(&self, weapon: u32) -> u32;
    /// The carried weapons (`0xDF9510`) whose `Equipment` TYPE is 0, in carry order.
    fn primaries(&self, holder: u32) -> Vec<u32>;
    /// The `SoundEffect` row (`0x017BDFD8`) `key` answers.
    fn sound_effect(&self, key: u32) -> Option<SoundEffectRow>;
    /// The object's position (`FUN_00665AF0`).
    fn position(&self, key: u32) -> Option<Vec3>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Order {
    /// Order 0.
    Start,
    /// Order 1: the object's first playing cue of that hash.
    Stop,
}

/// One post: the tables' key for the cue, and the object it is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Message {
    order: Order,
    object: u32,
    sound_set: u32,
    action: u32,
    param: u32,
}

/// The take each weapon's shots use (`0x005FF7C0`; X360 `0x82361AE8` and the ring in `0x82360FA8`): drawn when a
/// weapon first sounds and kept while it stays in a ring of 15. Weapons of one sound set avoid the take that set
/// drew last.
#[derive(Debug, Default)]
struct ShotVariants {
    weapons: [(u32, usize); 15],
    next_weapon: usize,
    sets: [u32; 6],
    last: [usize; 6],
    next_set: usize,
}

impl ShotVariants {
    fn of(&mut self, weapon: u32, sound_set: u32, rng: &mut Lcg) -> u32 {
        if let Some((_, take)) = self.weapons.iter().find(|(w, _)| *w == weapon) {
            return SHOT_VARIANTS[*take];
        }
        let take = self.draw(sound_set, rng);
        self.weapons[self.next_weapon] = (weapon, take);
        self.next_weapon = (self.next_weapon + 1) % self.weapons.len();
        SHOT_VARIANTS[take]
    }

    /// A set heard before: one of five, and the sixth when that repeats its last. Another set: one of six.
    fn draw(&mut self, sound_set: u32, rng: &mut Lcg) -> usize {
        if let Some(k) = self.sets.iter().position(|&s| s == sound_set) {
            let take = (rng.next_draw() % 5) as usize;
            self.last[k] = if take == self.last[k] { 5 } else { take };
            return self.last[k];
        }
        let k = self.next_set;
        self.sets[k] = sound_set;
        self.last[k] = (rng.next_draw() % 6) as usize;
        self.next_set = (k + 1) % self.sets.len();
        self.last[k]
    }
}

/// One object's started cues and how many of each are live.
#[derive(Clone, Copy, Debug, Default)]
struct Overlap {
    object: u32,
    cues: [u32; 5],
    counts: [i8; 5],
    len: usize,
}

/// The table at `+0x218` that bounds a cue's copies on one object (`FUN_005FFF60`; X360 `0x82362470`).
#[derive(Debug)]
struct Overlaps([Overlap; 50]);

impl Default for Overlaps {
    fn default() -> Self {
        Overlaps([Overlap::default(); 50])
    }
}

impl Overlaps {
    /// Count one more `cue` on `object`. True when more than two were live already: one of them is then stopped. A
    /// sixth cue on an object and a 51st object are not counted.
    fn start(&mut self, object: u32, cue: u32) -> bool {
        let at = match self.0.iter().position(|o| o.object == object) {
            Some(at) => at,
            None => {
                let Some(free) = self.0.iter().rposition(|o| o.object == 0) else { return false };
                self.0[free].object = object;
                free
            }
        };
        let o = &mut self.0[at];
        if let Some(k) = o.cues[..o.len].iter().position(|&c| c == cue) {
            let over = o.counts[k] > 2;
            o.counts[k] = o.counts[k].wrapping_add(1);
            return over;
        }
        if o.len < o.cues.len() {
            o.cues[o.len] = cue;
            o.counts[o.len] += 1;
            o.len += 1;
        }
        false
    }

    /// One `cue` on `object` ended, or never started (X360 `0x82362378`); an object with no live cue leaves the table.
    /// For a cue the table did not count the Xbox body decrements the byte before the counts; it is left alone here.
    fn release(&mut self, object: u32, cue: u32) {
        let Some(o) = self.0.iter_mut().find(|o| o.object == object) else { return };
        if let Some(k) = o.cues[..o.len].iter().position(|&c| c == cue) {
            o.counts[k] = o.counts[k].wrapping_sub(1);
        }
        if o.counts[..o.len].iter().all(|&n| n == 0) {
            *o = Overlap::default();
        }
    }
}

/// The translator's and the consumer's state.
#[derive(Debug, Default)]
pub struct SoundTranslator {
    variants: ShotVariants,
    messages: Vec<Message>,
    overlaps: Overlaps,
    /// The cues started here that have not ended.
    playing: Vec<(u32, u32, CueHandle)>,
    own_layers_logged: bool,
}

impl SoundTranslator {
    /// `FUN_00423AC0`.
    fn post(&mut self, order: Order, object: u32, sound_set: u32, action: u32, param: u32) {
        if self.messages.len() < MESSAGES {
            self.messages.push(Message { order, object, sound_set, action, param });
        }
    }

    /// `FUN_005FEF40`: one weapon event `{weapon, hash, word, owner}`.
    pub fn weapon_event(&mut self, [weapon, hash, _, owner]: [u32; 4], source: &dyn SoundSource, audio: &mut AudioEngine, rng: &mut Lcg) {
        if hash == EVENT_READIED {
            return readied(source.weapon_owner(weapon), source, audio);
        }
        let Some(row) = source.sound_effect(weapon) else { return };
        let set = row.sound_set;
        match hash {
            EVENT_BFBD4CAB => return self.post(Order::Start, weapon, set, ACTION_BFBD4CAB, NO_PARAM),
            EVENT_GIVEN => return self.post(Order::Start, weapon, set, ACTION_GIVEN, NO_PARAM),
            EVENT_DRY_FIRE => return self.post(Order::Start, weapon, set, ACTION_DRY_FIRE, NO_PARAM),
            _ => {}
        }
        // Drawn for every other event, also those that play nothing (`0x005FF09D`).
        let take = self.variants.of(weapon, set, rng);
        // `FUN_005FF530`: the player's own weapon has layers once its bank is in.
        let own = owner == source.character() && row.bank != 0 && audio.bank_loaded_by_hash(row.bank);
        match hash {
            EVENT_FIRED if own => {
                self.post(Order::Start, weapon, set, ACTION_OWN_SHOT, take);
                self.own_layers(weapon, set, ACTION_OWN_SHOT_REGION, ACTION_OWN_SHOT_GROUND);
            }
            EVENT_FIRED => self.post(Order::Start, weapon, set, ACTION_SHOT, take),
            EVENT_TRIGGER_PRESSED => {
                self.post(Order::Start, weapon, set, if own { ACTION_OWN_HELD } else { ACTION_HELD }, take);
            }
            EVENT_TRIGGER_RELEASED => {
                if own {
                    self.post(Order::Stop, weapon, set, ACTION_OWN_HELD, take);
                    self.own_layers(weapon, set, ACTION_OWN_RELEASE_REGION, ACTION_OWN_RELEASE_GROUND);
                }
                self.post(Order::Stop, weapon, set, ACTION_HELD, take);
            }
            _ => {}
        }
    }

    /// The two layers chosen by where the player is. STAND-IN: the keys are the sound region (`[[0x015386D8]+0xF0]`, the
    /// hash of its ambience bank, 0 outside any) and the ground material under the player (`FUN_005FCD50`, 0 without a
    /// human). Neither is ported, so both are 0.
    fn own_layers(&mut self, weapon: u32, set: u32, region: u32, ground: u32) {
        if !self.own_layers_logged {
            self.own_layers_logged = true;
            println!("[unported] FUN_005FF530: the sound region (0x608800) and the ground material (0x5FCD50) are not read; the player's shot layers use key 0 (stream audio, ambience)");
        }
        self.post(Order::Start, weapon, set, region, 0);
        self.post(Order::Start, weapon, set, ground, 0);
    }

    /// `FUN_005FD5F0`: the posted messages, then the stops the starts asked for (its second queue, `0x0122CEF8`).
    ///
    /// Its 32-entry cache only repeats the lookup's answers. The gate of `FUN_005FD760` (`0x005FD5B0`: a pause byte and a
    /// mute byte per category) is open here: all of them are 0 in both captures, and their writers are not ported.
    pub fn perform(&mut self, tables: Option<&SoundTables>, source: &dyn SoundSource, audio: &mut AudioEngine) {
        let mut over = Vec::new();
        for m in std::mem::take(&mut self.messages) {
            let cue = tables.and_then(|t| t.cue(m.sound_set, m.action, m.param)).unwrap_or(0);
            match m.order {
                Order::Stop => audio.stop_object_cue(u64::from(m.object), cue),
                Order::Start if cue == 0 || cue == NO_SOUND => {}
                Order::Start => {
                    if self.overlaps.start(m.object, cue) {
                        over.push((m.object, cue));
                    }
                    // A refused start is in the not-played log, and is counted off at once as its -1 handle is.
                    match audio.cue_sound_on_object(u64::from(m.object), source.position(m.object), cue) {
                        Ok(handle) => self.playing.push((m.object, cue, handle)),
                        Err(_) => self.overlaps.release(m.object, cue),
                    }
                }
            }
        }
        for (object, cue) in over {
            audio.stop_object_cue(u64::from(object), cue);
        }
        let overlaps = &mut self.overlaps;
        self.playing.retain(|&(object, cue, handle)| {
            let live = audio.cue_is_playing(handle);
            if !live {
                overlaps.release(object, cue);
            }
            live
        });
    }
}

/// `FUN_005FF140(owner, 1)` (X360 `0x82361398`): the banks of the primary weapons the player's character carries become
/// the wanted ones; the bank tick drops and loads to match.
fn readied(owner: u32, source: &dyn SoundSource, audio: &mut AudioEngine) {
    if owner != source.character() {
        return;
    }
    audio.wanted_banks_clear_owner(OWNER_WEAPON);
    for weapon in source.primaries(owner) {
        let Some(bank) = source.sound_effect(weapon).map(|r| r.bank).filter(|&b| b != 0) else { continue };
        audio.wanted_bank_add(bank, TYPE_SOUNDBANK, OWNER_WEAPON);
        audio.wanted_bank_add(bank, TYPE_WAVEBANK, OWNER_WEAPON);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The takes against draws worked by hand from [`Lcg::next_draw`]: a kept weapon draws nothing, a new set draws of
    /// six, a known set of five with the sixth in place of a repeat.
    #[test]
    fn a_weapon_keeps_its_take_and_a_set_does_not_repeat() {
        let (mut v, mut rng, mut hand) = (ShotVariants::default(), Lcg::game(), Lcg::game());
        let first = (hand.next_draw() % 6) as usize;
        assert_eq!(v.of(1, 0xAA, &mut rng), SHOT_VARIANTS[first]);
        assert_eq!(v.of(1, 0xAA, &mut rng), SHOT_VARIANTS[first]);
        assert_eq!(rng.state, hand.state, "the kept take draws nothing");
        let mut last = first;
        for weapon in 2..60 {
            let d = (hand.next_draw() % 5) as usize;
            let want = if d == last { 5 } else { d };
            assert_eq!(v.of(weapon, 0xAA, &mut rng), SHOT_VARIANTS[want], "weapon {weapon}");
            assert_ne!(want, last);
            last = want;
        }
        assert_eq!(rng.state, hand.state);
        // Weapon 1 left the ring of 15 long ago: it draws again.
        v.of(1, 0xAA, &mut rng);
        assert_ne!(rng.state, hand.state);
    }

    #[test]
    fn the_fourth_copy_of_a_cue_asks_for_a_stop() {
        let mut o = Overlaps::default();
        assert_eq!([0; 4].map(|_| o.start(7, 0xC)), [false, false, false, true]);
        assert!(!o.start(8, 0xC), "another object counts apart");
        o.release(7, 0xC);
        o.release(7, 0xC);
        assert!(!o.start(7, 0xC), "two ended: three live again");
        for _ in 0..3 {
            o.release(7, 0xC);
        }
        assert!(o.0.iter().all(|e| e.object != 7), "an object with no live cue leaves the table");
    }

    #[test]
    fn a_sixth_cue_on_an_object_is_not_counted() {
        let mut o = Overlaps::default();
        for cue in 1..=6 {
            assert!(!o.start(7, cue));
        }
        assert!([0; 5].iter().all(|_| !o.start(7, 6)), "never over: it has no count");
    }
}
