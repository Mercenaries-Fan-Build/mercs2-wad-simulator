//! The sound translator (`FUN_005FDA10`): engine events become cues started and stopped on objects.
//!
//! The exe's master sound update (`0x005FAA30`) runs, in order, the bank tick (`FUN_00601DD0`), the music, the
//! translator over its 14 event queues, then the consumer `FUN_005FD5F0`. A handler names no cue. It posts
//! `{order, object, category, SoundEffect word 0, action, third key}` (`FUN_00423AC0`), and the consumer looks the
//! cue up in the `Sounds` tables ([`SoundTables::cue`]) and starts or stops it on the object (`FUN_005FD760`).
//!
//! Ported: the weapon event queue `0x01271990` (handler `FUN_005FEF40`), the link-event queue `0x011CA560` (handler
//! `FUN_005FE880`: a vehicle's engine starts and stops with its driver) and the orders they post, start and stop. The
//! other queues and the orders 2 and 3 (toggle pause, stop all) are not, but the two handlers [`SoundTranslator::stance_cue`]
//! (`FUN_005FCC00`, the transition queue's bit 7) and [`SoundTranslator::pair_link`] (`FUN_005FED10`) and the second queue
//! `0x0122CEF8` the first posts to. Two posts come from outside the queues: an object with
//! a `SoundEffect` row sounds when its activation completes and stops its endless cues when it is deactivated
//! ([`SoundTranslator::created`], [`SoundTranslator::deactivated`]).
//!
//! An engine runs between its start and its stop in the update's first pass (`FUN_005FA720`,
//! [`SoundTranslator::update_engines`]), before the banks and the queues.
//!
//! Where the PC body is SecuROM VM code the Xbox 360 build's is the source, and its address is given as `X360`.

use std::collections::BTreeMap;

use crate::audio::banks::{OWNER_VEHICLE, OWNER_WEAPON, TYPE_SOUNDBANK, TYPE_WAVEBANK};
use crate::audio::vehicle_engine::{EngineModel, EngineSound, Reading, NO_PARAM};
use crate::audio::{AudioEngine, CueHandle};
use crate::combat::firing::{EVENT_DRY_FIRE, EVENT_FIRED, EVENT_TRIGGER_PRESSED, EVENT_TRIGGER_RELEASED};
use crate::combat::inventory::{EVENT_GIVEN, EVENT_READIED};
use crate::combat::stats::SoundEffectRow;
use mercs2_anim::graph::QueuedClipEvent;
use mercs2_core::glam::Vec3;
use crate::subscriber_queue::{LinkEvent, StateTransition};
use mercs2_core::random::Lcg;
use mercs2_formats::sound_table::{SoundTables, SHOT_VARIANTS};
use mercs2_formats::vehicle_engines::{EngineRecord, VehicleEngines};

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

/// An engine's loops for its driver, the local player, with the vehicle's bank in; and everybody else's.
const ENGINE_OWN: [u32; 3] = [0x8257_7648, 0x514C_1ED1, 0x6477_FFE6];
const ENGINE_ANY: [u32; 3] = [0xFBF9_A4B4, 0x8A55_F77D, 0xA1CE_D25E];
const ENGINE_STARTUP: u32 = 0x72B6_619E;
const ENGINE_SHUTDOWN: u32 = 0xC8F1_7F2A;
/// Posted when somebody sits down in a vehicle whose engine runs.
const ENGINE_SEATED: u32 = 0x8F66_6056;
/// Stopped when the driver leaves: the player, anybody else.
const ENGINE_LEFT_OWN: u32 = 0xFC70_3E23;
const ENGINE_LEFT: u32 = 0x6C15_643B;

/// The clip-event categories `FUN_005FCA00` posts for (`0x005FCA18`, `0x005FCA32`, `0x005FCA39`). Any other category,
/// the retail clips' misspelt `sound_suface` too, has no case and posts nothing.
const CATEGORY_SOUND: u32 = 0xDD62_BA1A;
const CATEGORY_SOUND_WEAPON: u32 = 0xCA6B_D545;
const CATEGORY_SOUND_SURFACE: u32 = 0x6823_7446;
/// The door sounds `FUN_005FEEA0` posts (`0x5FEF01`, `0x5FEED7`): `pandemic_hash_m2("door_open")` for the notification
/// "opening" and `pandemic_hash_m2("door_close")` for "closed".
const ACTION_DOOR_OPEN: u32 = 0x60FE_BEA0;
const ACTION_DOOR_CLOSE: u32 = 0xC4DB_FA5C;
/// An object's activation completed (`0x0066DB99`).
const ACTION_CREATED: u32 = 0x390A_DD0A;
/// The key a sound event carries when nothing names it (`0x005FCA10`): the tables' wildcard.
const WILDCARD: u32 = 0x27DE_7135;

/// The human stances the stance cue `0x005FCC00` tests: `pandemic_hash_m2("Swim")` (`0x005FCC0B`) and `pandemic_hash_m2("scuba")`
/// (`0x005FCC1E`; the stance census of `docs/reverse_engineer/human_character_controller_code_map.md` names it `Scuba`).
const STANCE_SWIM: u32 = 0x614D_B965;
const STANCE_SCUBA: u32 = 0x4BE8_214B;
/// The actions the stance cue posts (`0x005FCC55`, `0x005FCCA4`, `0x005FCD2F`), as the hashes of `scuba_rise`, `scuba_dive` and
/// `water_surface`: each name hashes to its word and fits the stance change it follows; the sound tables' action column is not read here.
const ACTION_SCUBA_RISE: u32 = 0x61D2_DF79;
const ACTION_SCUBA_DIVE: u32 = 0xDE62_6C54;
const ACTION_WATER_SURFACE: u32 = 0x3CB0_298A;
/// The cue the stance cue starts and stops through `0x00446340` (`0x005FCCDB`), as the hash of `underwater_ambience`, and the category
/// word of that record (`0x005FCCC9`).
const CUE_UNDERWATER_AMBIENCE: u32 = 0xF229_EF75;
const CATEGORY_AMBIENT: u32 = 3;
/// The cues the pair-link handler `0x005FED10` posts for its kinds 1, 2 and 3/4 (`0x005FED61`, `0x005FEDB5`, `0x005FEE52`). Their names
/// are not known except the third, which is the hash of `trailer_attach`.
const ACTION_LINK_KIND_1: u32 = 0x5988_4CB2;
const ACTION_LINK_KIND_2: u32 = 0x1251_C0AD;
const ACTION_LINK_KIND_3_4: u32 = 0x1361_1EE2;
/// The queue `0x0122CEF8` holds 0x80 records of 0x1C bytes; a full one drops the post (`0x00446362`).
const CUE_MESSAGES: usize = 0x80;

/// A message's third word. The overlap table counts only weapons'.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Category {
    /// 0: an object's own (`0x0066DB87`, `0x0066DCA0`).
    Object,
    /// 6.
    Weapon,
    /// 7.
    Engine,
    /// 8: a clip event's (`0x005FCBC1`).
    Clip,
}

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
    /// The vehicle a seat is in (`0xDF81CC` by `FUN_00648D80`); 0 for none.
    fn seat_vehicle(&self, seat: u32) -> u32;
    /// `SeatParameters` (`0x017BD808`) bit 0 of a seat; `None` without a record.
    fn seat_driver(&self, seat: u32) -> Option<bool>;
    /// The vehicle the local player's character sits in and whether it drives it (`[0x015386C0]` `+0x4`, `+0x8`, written by
    /// `FUN_00608AA0`).
    fn character_vehicle(&self) -> Option<(u32, bool)>;
    /// What a vehicle's engine model reads; `None` for one that is gone or whose class has no ported model.
    fn engine_reading(&self, vehicle: u32) -> Option<Reading>;
    /// The vehicles with a reading.
    fn engine_vehicles(&self) -> Vec<u32>;
    /// The weapon a character holds: `FUN_00527500(owner)` (slot `0x024590D0` -> `0x518F40`, PROVEN): the inventory record's
    /// `+0x00` (the equipped primary), else the first carried class-0 weapon whose edge has bit 0 and is not the record's
    /// `+0x0C` (`FUN_00526F30`, [`mercs2_combat::switch::held_weapon`]); 0 for none.
    fn held_weapon(&self, owner: u32) -> u32;
    /// The surface material under a character's feet; `None` when the port cannot read it. Retail reads the human object's
    /// slot `+0x70` (`0x005FCAD2`; `mov eax, [ecx+0x3F8]`, whose writer is not read), then `FUN_005FD210` when that answers 0
    /// (a 32-entry memo of the surface query `0x632150`, partly read).
    fn ground_surface(&self, guid: u32) -> Option<u32>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Order {
    /// Order 0.
    Start,
    /// Order 1: the object's first playing cue of that hash.
    Stop,
    /// Order 4: the object's cues that loop for ever.
    StopEndless,
}

/// One post: the tables' key for the cue, and the object it is for.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Message {
    order: Order,
    object: u32,
    category: Category,
    sound_set: u32,
    action: u32,
    param: u32,
    /// Words `+0xC` and `+0x10`: a parameter the cue starts with.
    value: Option<(u32, f32)>,
}

/// One record of the queue `0x0122CEF8` (`FUN_00446340`, the slot body `0x00544226`), whose reader `FUN_0058C7C0` hands it to `FUN_005FD760`
/// unchanged: a cue named by its own hash, not through the Sounds tables, on no object. 0x1C bytes: `{order, 0, category, 0, -1.0f, cue,
/// byte}`; the three bytes after the last are what the caller's stack held and `FUN_005FD760` reads only the byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CueMessage {
    order: Order,
    category: u32,
    cue: u32,
}

/// One record of the pair queue the translator pops at `0x005FDF04` through `FUN_005ED590` (the registry of `0x005Exxx`) and hands to
/// `FUN_005FED10`: `+0x00` the entity, `+0x04` the other entity, `+0x08` the kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PairLink {
    pub entity: u32,
    pub other: u32,
    pub kind: u32,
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

/// A vehicle's engine (the object `RuntimeSoundEffect` `0x017BF068` `+0x0` points to; offsets are the PC's).
#[derive(Debug)]
struct VehicleEngine {
    /// `+0x08`.
    playing: bool,
    /// `+0x09`: its driver has left; it stops once the model allows.
    stop_pending: bool,
    /// `+0x0A`: the local player's.
    own: bool,
    /// `+0x0B`: it is the player's and its bank was not in when it started.
    bank_missing: bool,
    /// `+0x0C`.
    model: EngineModel,
    /// The record `FUN_024EA880` (VM) answers for its sound set.
    record: EngineRecord,
}

/// The translator's and the consumer's state.
#[derive(Debug)]
pub struct SoundTranslator {
    variants: ShotVariants,
    messages: Vec<Message>,
    overlaps: Overlaps,
    /// The cues started here that have not ended.
    playing: Vec<(u32, u32, CueHandle)>,
    /// The queue `0x0122CEF8` the stance cue posts to (`FUN_00446340`): cues by their own hash, drained by [`Self::perform`] after the
    /// Sounds-table messages and before the stops those asked for.
    cue_messages: Vec<CueMessage>,
    /// The cues [`Self::perform`] started from `cue_messages` on no object and not yet stopped: object 0's links in the sound player's
    /// record (`FUN_00607510` mode 0 with object 0), whose first playing cue of a hash a stop record ends (`FUN_00603D20`).
    ambient: Vec<(u32, CueHandle)>,
    own_layers_logged: bool,
    /// The engines by vehicle.
    engines: BTreeMap<u32, VehicleEngine>,
    /// The vehicle the wanted vehicle bank is for (`[0x015386B4]` `+0x818`); 0 for none.
    bank_vehicle: u32,
    /// The random state `0x00DFCBB8` ([`mercs2_core::random`]): the gear changes' are its only ported draws.
    gear_rng: Lcg,
    /// Vehicles logged as having no engine the port can run, and whether the mounted guns have been.
    silent_logged: std::collections::BTreeSet<u32>,
    mounted_logged: bool,
    /// The clip events logged as asking for a sound the port cannot key, by (category, name).
    clip_silent_logged: std::collections::BTreeSet<(u32, u32)>,
    /// The creation sounds logged, by (SoundSet, cue).
    created_logged: std::collections::BTreeSet<(u32, u32)>,
}

impl Default for SoundTranslator {
    fn default() -> Self {
        SoundTranslator {
            variants: ShotVariants::default(),
            messages: Vec::new(),
            overlaps: Overlaps::default(),
            playing: Vec::new(),
            cue_messages: Vec::new(),
            ambient: Vec::new(),
            own_layers_logged: false,
            engines: BTreeMap::new(),
            bank_vehicle: 0,
            gear_rng: Lcg::game(),
            silent_logged: Default::default(),
            mounted_logged: false,
            clip_silent_logged: Default::default(),
            created_logged: Default::default(),
        }
    }
}

impl SoundTranslator {
    /// `FUN_00423AC0`, a weapon's.
    fn post(&mut self, order: Order, object: u32, sound_set: u32, action: u32, param: u32) {
        self.post_as(Message { order, object, category: Category::Weapon, sound_set, action, param, value: None });
    }

    fn post_as(&mut self, message: Message) {
        if self.messages.len() < MESSAGES {
            self.messages.push(message);
        }
    }

    /// `FUN_00423AC0`, an engine's.
    fn post_engine(&mut self, order: Order, vehicle: u32, sound_set: u32, actions: &[u32]) {
        for &action in actions {
            self.post_as(Message { order, object: vehicle, category: Category::Engine, sound_set, action, param: NO_PARAM, value: None });
        }
    }

    /// The messages an engine's model posts.
    fn post_model(&mut self, vehicle: u32, sound_set: u32, sounds: &[EngineSound]) {
        for &sound in sounds {
            let (order, action, param, value) = match sound {
                EngineSound::Start(action) => (Order::Start, action, NO_PARAM, None),
                EngineSound::Stop(action) => (Order::Stop, action, NO_PARAM, None),
                EngineSound::StartWith { action, key, param, value } => (Order::Start, action, key, Some((param, value))),
            };
            self.post_as(Message { order, object: vehicle, category: Category::Engine, sound_set, action, param, value });
        }
    }

    /// `FUN_005FA720` over the engines (`FUN_006092E0` to `FUN_00604470`), then the bank pass' late start
    /// (`0x00602A78`): the player's vehicle bank has come in. It runs before the frame's events. A vehicle new to the world
    /// gets its engine here; retail's is made at its activation (`0x0066DAF0`).
    pub fn update_engines(&mut self, dt: f32, source: &dyn SoundSource, engines: Option<&VehicleEngines>, audio: &AudioEngine) {
        if engines.is_some() {
            for vehicle in source.engine_vehicles() {
                self.engine(vehicle, source, engines);
            }
        }
        let driven = source.character_vehicle().filter(|&(_, driver)| driver).map(|(vehicle, _)| vehicle);
        for vehicle in self.engines.keys().copied().collect::<Vec<_>>() {
            let Some(reading) = source.engine_reading(vehicle) else {
                // Its row goes with it; its endless cues stop in `update_object_emitters`.
                self.engines.remove(&vehicle);
                continue;
            };
            if self.engines.get(&vehicle).is_some_and(|e| e.stop_pending && e.model.may_stop()) {
                self.stop_engine(vehicle);
            }
            let Some(e) = self.engines.get_mut(&vehicle) else { continue };
            let mut sounds = Vec::new();
            let reading = Reading { occupied: driven == Some(vehicle), ..reading };
            let stalled = e.model.stalled();
            e.model.update(&e.record, dt, reading, &mut self.gear_rng, &mut sounds);
            let (set, stalls) = (e.record.sound_set, !stalled && e.model.stalled());
            self.post_model(vehicle, set, &sounds);
            if stalls {
                self.stop_engine(vehicle);
            }
        }
        let late = self.bank_vehicle;
        if self.engines.get(&late).is_some_and(|e| e.bank_missing) && bank_in(late, source, audio) {
            self.start_engine(late, true, false, true);
        }
    }

    /// The parameters each engine's cues read (`FUN_00607760` to the model's slot `+0x14`), after the frame's cues have
    /// started and before their emitters move.
    pub fn engine_params(&self, audio: &mut AudioEngine) {
        for (&vehicle, e) in &self.engines {
            audio.set_object_params(u64::from(vehicle), &e.model.params());
        }
    }

    /// `FUN_005FE880`: one event of the link-event queue.
    pub fn seat_event(&mut self, e: &LinkEvent, source: &dyn SoundSource, engines: Option<&VehicleEngines>, audio: &mut AudioEngine) {
        let (rider, seat, vehicle) = (e.object, e.seat, source.seat_vehicle(e.seat));
        let is_player = rider != 0 && rider == source.character();
        let player_drives = source.character_vehicle() == Some((vehicle, true));
        let row = source.sound_effect(vehicle);
        match e.kind {
            // Getting in: the vehicle's bank is wanted before the player sits down.
            2 => {
                if let Some(bank) = row.map(|r| r.bank).filter(|&b| b != 0 && is_player) {
                    audio.wanted_banks_clear_owner(OWNER_VEHICLE);
                    audio.wanted_bank_add(bank, TYPE_SOUNDBANK, OWNER_VEHICLE);
                    audio.wanted_bank_add(bank, TYPE_WAVEBANK, OWNER_VEHICLE);
                    self.bank_vehicle = vehicle;
                }
                self.mounted_guns(rider, source, audio);
            }
            3 => {
                let Some(driver) = source.seat_driver(seat) else { return };
                if row.is_none() || !self.engine(vehicle, source, engines) {
                    return;
                }
                let loaded = bank_in(vehicle, source, audio);
                if driver {
                    let own = is_player || source.character_vehicle().is_some_and(|(v, _)| v == vehicle);
                    self.start_engine(vehicle, own, own, loaded);
                } else if player_drives {
                    self.start_engine(vehicle, true, false, loaded);
                }
            }
            // Left.
            6 => {
                if let (Some(row), Some(driver)) = (row, source.seat_driver(seat)) {
                    if driver {
                        if let Some(engine) = self.engines.get_mut(&vehicle) {
                            engine.stop_pending = true;
                        }
                        self.post_engine(Order::Stop, vehicle, row.sound_set, &[if is_player { ENGINE_LEFT_OWN } else { ENGINE_LEFT }]);
                    } else if player_drives {
                        self.start_engine(vehicle, false, false, false);
                    }
                }
                readied(rider, source, audio);
            }
            7 if is_player => audio.music.hijack_vehicle_left(),
            // Another seat of the vehicle: `+0x18` the new one, `+0x1C` the old.
            0xB => {
                self.mounted_guns(rider, source, audio);
                if source.seat_driver(seat) == Some(true) && self.engine(vehicle, source, engines) {
                    self.start_engine(vehicle, is_player, true, is_player && bank_in(vehicle, source, audio));
                }
                if source.seat_driver(e.word_1c) == Some(true) {
                    if let Some(engine) = self.engines.get_mut(&source.seat_vehicle(e.word_1c)) {
                        engine.stop_pending = true;
                    }
                }
            }
            _ => {}
        }
    }

    /// `FUN_005FF230`: the banks of the guns mounted at the seat, or with none of the weapons the player carries. Only the
    /// second half is ported.
    fn mounted_guns(&mut self, rider: u32, source: &dyn SoundSource, audio: &mut AudioEngine) {
        if !self.mounted_logged {
            self.mounted_logged = true;
            println!("[unported] 0x005FF230 the guns mounted at a seat are not walked (stream audio, mounted guns); their banks are not asked for");
        }
        readied(rider, source, audio);
    }

    /// Whether `vehicle` has an engine, made now if its row asks for one (`0x0066DAF0`).
    fn engine(&mut self, vehicle: u32, source: &dyn SoundSource, engines: Option<&VehicleEngines>) -> bool {
        if self.engines.contains_key(&vehicle) {
            return true;
        }
        let Some(set) = source.sound_effect(vehicle).filter(|r| r.engine as i32 >= 1).map(|r| r.sound_set) else { return false };
        let model = source.engine_reading(vehicle).and_then(|r| r.motion).map(|m| EngineModel::new(&m));
        let (Some(record), Some(model)) = (engines.and_then(|t| t.record(set)), model) else {
            if self.silent_logged.insert(set) {
                println!("[unported] 0x006044F0 no engine for 0x{vehicle:08X} (sound set 0x{set:08X}): only the boat's and the car's models are ported, over a loaded VehicleEngines row (stream audio, tanks and helicopters); it stays silent");
            }
            return false;
        };
        let engine = VehicleEngine { playing: false, stop_pending: false, own: false, bank_missing: false, model, record };
        self.engines.insert(vehicle, engine);
        true
    }

    /// `FUN_00604720`: `own` the local player's, `startup` with the starter's sound, `loaded` its bank is in.
    fn start_engine(&mut self, vehicle: u32, own: bool, startup: bool, loaded: bool) {
        let Some(e) = self.engines.get_mut(&vehicle) else { return };
        let (was_playing, was_own, set) = (e.playing, e.own, e.record.sound_set);
        (e.playing, e.stop_pending, e.own, e.bank_missing) = (true, false, own, own && !loaded);
        if own {
            println!("[sound] the player's engine 0x{vehicle:08X} (sound set 0x{set:08X}) {}, its bank {}", if was_playing { "goes on" } else { "starts" }, if loaded { "in" } else { "still out" });
        }
        if !was_playing {
            self.post_engine(Order::Start, vehicle, set, if own && loaded { &ENGINE_OWN } else { &ENGINE_ANY });
            if startup {
                self.post_engine(Order::Start, vehicle, set, &[ENGINE_STARTUP]);
            }
            return;
        }
        if !own && was_own {
            self.post_engine(Order::Stop, vehicle, set, &ENGINE_OWN);
            self.post_engine(Order::Start, vehicle, set, &ENGINE_ANY);
        } else if own && loaded {
            self.post_engine(Order::Stop, vehicle, set, &ENGINE_OWN);
            self.post_engine(Order::Stop, vehicle, set, &ENGINE_ANY);
            self.post_engine(Order::Start, vehicle, set, &ENGINE_OWN);
        }
        self.post_engine(Order::Start, vehicle, set, &[ENGINE_SEATED]);
    }

    /// `FUN_00604D30(0)`.
    fn stop_engine(&mut self, vehicle: u32) {
        let Some(e) = self.engines.get_mut(&vehicle) else { return };
        let (playing, own, set, rest) = (e.playing, e.own && !e.bank_missing, e.record.sound_set, e.model.stopped());
        e.stop_pending = false;
        if playing {
            if e.own {
                println!("[sound] the player's engine 0x{vehicle:08X} stops");
            }
            (e.playing, e.own, e.bank_missing) = (false, false, false);
            self.post_engine(Order::Stop, vehicle, set, if own { &ENGINE_OWN } else { &ENGINE_ANY });
            self.post_engine(Order::Start, vehicle, set, &[ENGINE_SHUTDOWN]);
            self.post_model(vehicle, set, rest);
        }
    }

    /// `FUN_005FCA00`: one clip event `{guid, category, name}` of the clip-event queue (`0x67BE70`), as the translator drains
    /// it on its mask bit (`0x005FDAB4`). `sound`, `sound_weapon` and `sound_surface` post `{start, guid, 8, ...,
    /// SoundSet, name, third key}`; every other category posts nothing.
    ///
    /// - SoundSet: word 0 of the guid's `SoundEffect` row (`FUN_005857E0` on `0x017BDFD8`), else the wildcard.
    /// - `sound_weapon`'s third key: word 0 of the held weapon's `SoundEffect` row, else the wildcard.
    /// - `sound_surface`'s third key: the surface under the guid ([`SoundSource::ground_surface`]). Retail gates it on the
    ///   object's slot `+0xE0` answering 1 and posts the wildcard when it does not; neither is read. When the port cannot
    ///   read the surface the event stays silent, logged once.
    ///
    /// Not carried: the float at message word 4 (`[edi+0x50]` of the object's first record, `0x005FCB3B`), which the
    /// lookup does not take.
    pub fn clip_event(&mut self, e: QueuedClipEvent, source: &dyn SoundSource) {
        let param = match e.a {
            CATEGORY_SOUND => WILDCARD,
            CATEGORY_SOUND_WEAPON => match source.held_weapon(e.guid) {
                0 => WILDCARD,
                weapon => set_of_row(source, weapon),
            },
            CATEGORY_SOUND_SURFACE => match source.ground_surface(e.guid) {
                Some(surface) => surface,
                None => {
                    if self.clip_silent_logged.insert((e.a, e.b)) {
                        println!("[unported] 0x005FCA00 clip event 0x{:08X} (sound_surface) of 0x{:08X} stays silent; the ground surface under the feet is not read here (the human object's slot +0x70, FUN_005FD210), only a terrain cell's material list is", e.b, e.guid);
                    }
                    return;
                }
            },
            _ => return,
        };
        let sound_set = set_of_row(source, e.guid);
        self.post_as(Message { order: Order::Start, object: e.guid, category: Category::Clip, sound_set, action: e.b, param, value: None });
    }

    /// `FUN_005FCC00`: one record of the transition queue (`0x0122ECE8`, the translator's bit 7, popped at `0x005FDBF1`), the swim and
    /// scuba stance change's cue. `stance` is the stance set (`+0x04`, the exe's `A`) and `old_stance` the one before (`+0x0C`, `B`):
    ///
    /// - `A` Swim and `B` scuba: `scuba_rise` as `{start, guid, 8, wildcard, action, wildcard}`, then the record `{stop, no object, 3,
    ///   underwater_ambience}` through `FUN_00446340`;
    /// - `A` Swim, `B` anything else: `water_surface` only;
    /// - `A` scuba (`B` anything): `scuba_dive`, then `{start, no object, 3, underwater_ambience}`;
    /// - `A` neither and `B` Swim: `water_surface` only; anything else posts nothing.
    pub fn stance_cue(&mut self, t: &StateTransition) {
        let (a, b) = (t.stance, t.old_stance);
        let (action, ambience) = if a == STANCE_SWIM {
            if b == STANCE_SCUBA {
                (ACTION_SCUBA_RISE, Some(Order::Stop))
            } else {
                (ACTION_WATER_SURFACE, None)
            }
        } else if a == STANCE_SCUBA {
            (ACTION_SCUBA_DIVE, Some(Order::Start))
        } else if b == STANCE_SWIM {
            (ACTION_WATER_SURFACE, None)
        } else {
            return;
        };
        self.post_as(Message { order: Order::Start, object: t.guid, category: Category::Clip, sound_set: WILDCARD, action, param: WILDCARD, value: None });
        if let Some(order) = ambience {
            self.post_cue(CueMessage { order, category: CATEGORY_AMBIENT, cue: CUE_UNDERWATER_AMBIENCE });
        }
    }

    /// `FUN_00446340`: a cue record onto the queue `0x0122CEF8`; a full queue (0x80, `0x00446362`) drops it.
    fn post_cue(&mut self, message: CueMessage) {
        if self.cue_messages.len() < CUE_MESSAGES {
            self.cue_messages.push(message);
        }
    }

    /// `FUN_005FED10`: one record `{entity, other, kind}` of the pair queue the translator pops at `0x005FDF04`. Kinds 1 to 4 post
    /// `{order, entity, 7, SoundEffect word 0 of entity, action, SoundEffect word 0 of other}`, a missing row giving the wildcard:
    /// kind 1 and 2 start their own actions, kind 3 starts [`ACTION_LINK_KIND_3_4`] and kind 4 stops it. Any other kind posts nothing.
    pub fn pair_link(&mut self, link: &PairLink, source: &dyn SoundSource) {
        let (order, action) = match link.kind {
            1 => (Order::Start, ACTION_LINK_KIND_1),
            2 => (Order::Start, ACTION_LINK_KIND_2),
            3 => (Order::Start, ACTION_LINK_KIND_3_4),
            4 => (Order::Stop, ACTION_LINK_KIND_3_4),
            _ => return,
        };
        let other = set_of_row(source, link.other);
        let sound_set = set_of_row(source, link.entity);
        self.post_as(Message { order, object: link.entity, category: Category::Engine, sound_set, action, param: other, value: None });
    }

    /// `FUN_005FEEA0`: one door record the native drain of the door ring took. Type 2 (opening) posts `door_open` and type 5
    /// (closed) posts `door_close`, as `{start, entity, 7, SoundEffect word 0, action, the door's name}`; every other type, and an
    /// entity with no `SoundEffect` row (`FUN_005857E0` on `0x017BDFD8`), posts nothing. The messages carry category 7, the
    /// number the engine's carry too.
    pub fn door_notification(&mut self, msg: mercs2_anim::bone_controllers::DoorMessage, source: &dyn SoundSource) {
        use mercs2_anim::bone_controllers::door_message;
        let action = match msg.kind {
            door_message::OPENING => ACTION_DOOR_OPEN,
            door_message::CLOSED => ACTION_DOOR_CLOSE,
            _ => return,
        };
        let Some(row) = source.sound_effect(msg.entity) else { return };
        self.post_as(Message { order: Order::Start, object: msg.entity, category: Category::Engine, sound_set: row.sound_set, action, param: msg.name, value: None });
    }

    /// The `SoundEffect` complete `0x0066DAF0` of an object whose row has CreationEvent 1 and whose draw passed: `{start, object,
    /// 0, SoundSet, 0x390ADD0A, wildcard}` (`0x0066DB71`..`0x0066DBA9`).
    pub fn created(&mut self, object: u32, sound_set: u32) {
        self.post_as(Message { order: Order::Start, object, category: Category::Object, sound_set, action: ACTION_CREATED, param: WILDCARD, value: None });
    }

    /// The `SoundEffect` deactivate `0x0066DC60` of an object that has cues: `{4, object, 0, 0, 0, wildcard}`.
    pub fn deactivated(&mut self, object: u32) {
        self.post_as(Message { order: Order::StopEndless, object, category: Category::Object, sound_set: 0, action: 0, param: WILDCARD, value: None });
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
            println!("[unported] 0x005FF530 the sound region (0x608800) and the ground material (0x5FCD50) are not read; the player's shot layers use key 0 (stream audio, ambience)");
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
                Order::StopEndless => audio.stop_object_endless(u64::from(m.object)),
                Order::Start if cue == 0 || cue == NO_SOUND => {}
                // A refused start is in the not-played log.
                // A clip sound is one shot: no overlap count (`FUN_005FD760` counts category 6 only). A refused start is in the
                // not-played log.
                Order::Start if m.category == Category::Clip => {
                    let name = format!("clip sound 0x{:08X} set 0x{:08X} param 0x{:08X} object 0x{:08X}", m.action, m.sound_set, m.param, m.object);
                    match audio.cue_sound_on_object(u64::from(m.object), source.position(m.object), cue) {
                        Ok(handle) => println!("[sound] {name}: cue 0x{cue:08X}, waves (bank, index, clip) {:08X?}", audio.cue_waves(handle)),
                        Err(e) => println!("[sound] {name}: cue 0x{cue:08X} refused: {e:?}"),
                    }
                }
                Order::Start if m.category == Category::Object => {
                    let started = audio.cue_sound_on_object(u64::from(m.object), source.position(m.object), cue);
                    if self.created_logged.insert((m.sound_set, cue)) {
                        println!("[sound] set 0x{:08X}: an object's first sound is cue 0x{cue:08X} (first: 0x{:08X} at {:?}): {started:?}", m.sound_set, m.object, source.position(m.object));
                    }
                }
                Order::Start if m.category == Category::Engine => drop(audio.cue_sound_on_object_with(u64::from(m.object), source.position(m.object), cue, m.value)),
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
        // The second queue `0x0122CEF8` (`0x005FD5F0`'s second loop): the cues posted by their own hash come before the stops the
        // overlap count asked for, which the loop above posts as it goes.
        for m in std::mem::take(&mut self.cue_messages) {
            self.perform_cue(m, audio);
        }
        for (object, cue) in over {
            audio.stop_object_cue(u64::from(object), cue);
        }
        self.ambient.retain(|&(_, handle)| audio.cue_is_playing(handle));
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

impl SoundTranslator {
    /// `FUN_005FD760` on one record of the second queue: order 0 starts the cue on no object (`FUN_00607510` mode 0 with object 0, which
    /// plays it 2D) unless it is the tables' "no sound"; order 1 stops the first playing cue of that hash of that object's record. The
    /// start's other gate, the answer of `0x024E6720` for the cue, is not read.
    fn perform_cue(&mut self, m: CueMessage, audio: &mut AudioEngine) {
        match m.order {
            Order::Start if m.cue == NO_SOUND => {}
            Order::Start => {
                if let Ok(handle) = audio.cue_sound_on_object(0, None, m.cue) {
                    self.ambient.push((m.cue, handle));
                }
            }
            Order::Stop => {
                if let Some(&(_, handle)) = self.ambient.iter().find(|&&(cue, handle)| cue == m.cue && audio.cue_is_playing(handle)) {
                    audio.stop_sound(handle);
                }
            }
            Order::StopEndless => {}
        }
    }
}

/// Word 0 of `key`'s `SoundEffect` row, else the wildcard (`FUN_005857E0`, `0x005FCA6A`).
fn set_of_row(source: &dyn SoundSource, key: u32) -> u32 {
    source.sound_effect(key).map_or(WILDCARD, |r| r.sound_set)
}

/// Whether the bank of `vehicle`'s row is in (`FUN_006022F0`).
fn bank_in(vehicle: u32, source: &dyn SoundSource, audio: &AudioEngine) -> bool {
    source.sound_effect(vehicle).is_some_and(|r| r.bank != 0 && audio.bank_loaded_by_hash(r.bank))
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

    /// A source whose answers the clip-event tests set.
    struct Fake {
        rows: Vec<(u32, u32)>,
        held: u32,
        surface: Option<u32>,
    }

    impl SoundSource for Fake {
        fn character(&self) -> u32 {
            0
        }
        fn weapon_owner(&self, _: u32) -> u32 {
            0
        }
        fn primaries(&self, _: u32) -> Vec<u32> {
            Vec::new()
        }
        fn sound_effect(&self, key: u32) -> Option<SoundEffectRow> {
            self.rows.iter().find(|r| r.0 == key).map(|r| SoundEffectRow { sound_set: r.1, engine: 0, creation_event: 0, creation_probability: 0.0, bank: 0 })
        }
        fn position(&self, _: u32) -> Option<Vec3> {
            None
        }
        fn seat_vehicle(&self, _: u32) -> u32 {
            0
        }
        fn seat_driver(&self, _: u32) -> Option<bool> {
            None
        }
        fn character_vehicle(&self) -> Option<(u32, bool)> {
            None
        }
        fn engine_reading(&self, _: u32) -> Option<Reading> {
            None
        }
        fn engine_vehicles(&self) -> Vec<u32> {
            Vec::new()
        }
        fn held_weapon(&self, _: u32) -> u32 {
            self.held
        }
        fn ground_surface(&self, _: u32) -> Option<u32> {
            self.surface
        }
    }

    fn clip(category: u32, name: u32) -> QueuedClipEvent {
        QueuedClipEvent { a: category, b: name, guid: 7, mask: 0 }
    }

    /// `FUN_005FCA00`'s keys: `sound` posts the object's set with the wildcard, `sound_weapon` the object's set with the held
    /// weapon's set, `sound_surface` the object's set with the surface; the other categories, `sound_suface` among them,
    /// post nothing; a surface the port cannot read posts nothing; an object with no row posts the wildcard set.
    #[test]
    fn a_clip_event_posts_the_key_its_category_names() {
        let mut t = SoundTranslator::default();
        let source = Fake { rows: vec![(7, 0xAAAA), (9, 0xBBBB)], held: 9, surface: Some(0xCCCC) };
        t.clip_event(clip(CATEGORY_SOUND, 1), &source);
        t.clip_event(clip(CATEGORY_SOUND_WEAPON, 2), &source);
        t.clip_event(clip(CATEGORY_SOUND_SURFACE, 3), &source);
        for other in [0xEB1A_F82E, 0x4A09_E56C, 0] {
            t.clip_event(clip(other, 4), &source);
        }
        let key = |m: &Message| (m.order, m.object, m.category, m.sound_set, m.action, m.param);
        let posted: Vec<_> = t.messages.iter().map(key).collect();
        assert_eq!(
            posted,
            [
                (Order::Start, 7, Category::Clip, 0xAAAA, 1, WILDCARD),
                (Order::Start, 7, Category::Clip, 0xAAAA, 2, 0xBBBB),
                (Order::Start, 7, Category::Clip, 0xAAAA, 3, 0xCCCC),
            ]
        );
        let mut t = SoundTranslator::default();
        t.clip_event(clip(CATEGORY_SOUND_SURFACE, 3), &Fake { rows: Vec::new(), held: 0, surface: None });
        assert!(t.messages.is_empty(), "an unread surface stays silent");
        t.clip_event(clip(CATEGORY_SOUND_WEAPON, 2), &Fake { rows: Vec::new(), held: 0, surface: None });
        assert_eq!(t.messages.iter().map(key).collect::<Vec<_>>(), [(Order::Start, 7, Category::Clip, WILDCARD, 2, WILDCARD)]);
    }

    /// `FUN_005FEEA0`: the notification "opening" posts `door_open` and "closed" posts `door_close`, each with the entity's
    /// sound set and the door's name; opened, closing and the open and close commands post nothing; an entity with no
    /// `SoundEffect` row posts nothing.
    #[test]
    fn a_door_notification_posts_its_sound() {
        use mercs2_anim::bone_controllers::{door_message as dm, DoorMessage};
        let door = |kind| DoorMessage { kind, entity: 7, name: 0xD00D, flag: 1 };
        let mut t = SoundTranslator::default();
        let source = Fake { rows: vec![(7, 0xAAAA)], held: 0, surface: None };
        for kind in [dm::OPEN, dm::CLOSE, dm::OPENING, dm::OPENED, dm::CLOSING, dm::CLOSED] {
            t.door_notification(door(kind), &source);
        }
        let key = |m: &Message| (m.order, m.object, m.category, m.sound_set, m.action, m.param);
        assert_eq!(
            t.messages.iter().map(key).collect::<Vec<_>>(),
            [(Order::Start, 7, Category::Engine, 0xAAAA, ACTION_DOOR_OPEN, 0xD00D), (Order::Start, 7, Category::Engine, 0xAAAA, ACTION_DOOR_CLOSE, 0xD00D)]
        );
        assert_eq!(ACTION_DOOR_OPEN, mercs2_formats::hash::pandemic_hash_m2("door_open"));
        assert_eq!(ACTION_DOOR_CLOSE, mercs2_formats::hash::pandemic_hash_m2("door_close"));
        let mut t = SoundTranslator::default();
        t.door_notification(DoorMessage { entity: 9, ..door(dm::OPENING) }, &source);
        assert!(t.messages.is_empty());
    }

    /// `0x005FEEA0` against the exe over `tests/fn_vectors/005feea0.yaml` (26 returned cases: the kinds that return at once,
    /// kinds 2 and 5 on a pool with no row (flag bit 3 clear and set), on a pool with the entity's row, a probe collision, and
    /// the sound queue's last slot and a full queue). The exe's sound queue (`0x01228CB0` count, 32-byte records from
    /// `0x01228CD8`, capacity 0x200) is the port's `messages`: the port's list starts with as many messages as the exe's
    /// count, and the record the exe appended is compared with the message the port posted (`{0, entity, 7, 0, -1.0, sound
    /// set, action, name}`; the words `+0xC`/`+0x10` are the port's `value: None`).
    #[test]
    fn fn_005feea0_door_notification_dispatch() {
        use mercs2_anim::bone_controllers::DoorMessage;
        use mercs2_formats::fn_vectors::{End, Vectors};
        let v = Vectors::parse(include_str!("../tests/fn_vectors/005feea0.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x005feea0"));
        assert_eq!(v.header("image_sha256"), Some("8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba"));
        let word = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"));
        let (mut posted, mut dropped, mut missed) = (0, 0, 0);
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {}", c.index);
            let msg = c.inputs[0].as_slice();
            let kind = word(msg, 0);
            let door = DoorMessage { kind, entity: word(msg, 4), name: word(msg, 8), flag: 1 };
            // the pool's rows as the exe's case holds them: key slot j (keys input) with the row word 0 at row j (rows input)
            let (keys, rows) = (c.inputs[3].as_slice(), c.inputs[5].as_slice());
            let rows: Vec<(u32, u32)> = (0..4).map(|j| (word(keys, 4 * j), word(rows, 16 * j))).filter(|r| r.0 != u32::MAX).collect();
            let count_in = word(&c.inputs[1], 0) as usize;
            assert!(count_in <= 4096, "case {}: {count_in} messages would size the queue", c.index);
            let count_out = word(&c.outputs[0], 0) as usize;
            let mut t = SoundTranslator::default();
            let filler = Message { order: Order::Stop, object: 0, category: Category::Object, sound_set: 0, action: 0, param: 0, value: None };
            t.messages = vec![filler; count_in];
            t.door_notification(door, &Fake { rows, held: 0, surface: None });
            assert_eq!(t.messages.len(), count_out, "case {} (kind {kind}): the queue count", c.index);
            if count_out == count_in {
                if [2, 5].contains(&kind) {
                    if count_in >= MESSAGES {
                        dropped += 1;
                    } else {
                        missed += 1;
                    }
                }
                continue;
            }
            posted += 1;
            let rec = if count_in == 0x1FF { &c.outputs[2][..] } else { &c.outputs[1][32 * count_in..32 * count_in + 32] };
            let m = t.messages.last().expect("a message");
            assert_eq!(
                (m.order, m.object, m.category, m.value.is_none(), m.sound_set, m.action, m.param),
                (Order::Start, word(rec, 4), Category::Engine, true, word(rec, 20), word(rec, 24), word(rec, 28)),
                "case {}: the message the exe queued",
                c.index
            );
            assert_eq!((word(rec, 0), word(rec, 8), word(rec, 12), word(rec, 16)), (0, 7, 0, 0xBF80_0000), "case {}: order, category 7, the unset value", c.index);
        }
        assert!(posted >= 6 && dropped == 1 && missed >= 4, "posted {posted} dropped {dropped} missed {missed}: the spec reaches the post, the full queue and the misses");
    }

    /// `0x0066DAF0` and `0x0066DC60`: an object's creation sound is a start of action `0x390ADD0A` with the wildcard, its
    /// deactivate the stop of its endless cues.
    #[test]
    fn a_created_object_sounds_and_a_deactivated_one_stops_its_endless_cues() {
        let mut t = SoundTranslator::default();
        t.created(7, 0xACAF_4D06);
        t.deactivated(7);
        let key = |m: &Message| (m.order, m.object, m.category, m.sound_set, m.action, m.param);
        assert_eq!(
            t.messages.iter().map(key).collect::<Vec<_>>(),
            [(Order::Start, 7, Category::Object, 0xACAF_4D06, 0x390A_DD0A, 0x27DE_7135), (Order::StopEndless, 7, Category::Object, 0, 0, 0x27DE_7135)]
        );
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

/// `0x005FCC00` ([`SoundTranslator::stance_cue`]) and `0x005FED10` ([`SoundTranslator::pair_link`]) against the exe's bytes over
/// `tests/fn_vectors/005fcc00.vec` and `tests/fn_vectors/005fed10_rows*.vec`. Both functions only post: the exe's queue `0x01228CB0` (count,
/// 0x20-byte records from `0x01228CD8`) is the port's `messages`, and the queue `0x0122CEF8` (count, 0x1C-byte records from `0x0122CF20`)
/// is `cue_messages`. The record of each queue is compared whole, and so is the header of each queue beyond its count (the consumer-bit
/// byte and the per-bit counters stay 0: the spec pokes the bit mask `[0x01228CB4]` / `[0x0122CEFC]` to 0, as the image holds it).
/// The three bytes after the last of the 0x1C-byte record (`+0x19..+0x1C`) are what the caller's stack held; `FUN_005FD760` reads the byte
/// at `+0x18` only, and they are not compared.
#[cfg(test)]
mod fn_vectors_w_sound {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};
    use std::cell::RefCell;
    use std::collections::VecDeque;

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";
    /// The table `0x005857E0` is handed (`mov ecx, 0x17BDFD8` at `0x005FED30`).
    const SOUND_EFFECT_TABLE: u32 = 0x017B_DFD8;

    fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    }

    /// The first word of a queue record: `FUN_005FD760`'s switch (0 starts, 1 stops, 4 stops the endless cues).
    fn order_word(o: Order) -> u32 {
        match o {
            Order::Start => 0,
            Order::Stop => 1,
            Order::StopEndless => 4,
        }
    }

    /// The 0x20 bytes `FUN_00423AC0` copies to the queue: `{order, object, category, +0xC, +0x10, SoundSet, action, third key}`; words
    /// `+0xC` and `+0x10` are the cue's parameter, or 0 and the -1.0f at `0x00DFDB5C` (bytes `000080BF`) when it has none.
    fn message_record(m: &Message) -> [u8; 0x20] {
        let (param, value) = m.value.unwrap_or((0, -1.0));
        let category = match m.category {
            Category::Object => 0,
            Category::Weapon => 6,
            Category::Engine => 7,
            Category::Clip => 8,
        };
        let words = [order_word(m.order), m.object, category, param, value.to_bits(), m.sound_set, m.action, m.param];
        let mut b = [0u8; 0x20];
        for (i, w) in words.iter().enumerate() {
            b[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
        }
        b
    }

    /// The 0x1C bytes `FUN_00446340` copies to its queue, up to the byte at `+0x18` (0: `0x005FCCE3`, `mov [esp+0x20], bl`).
    fn cue_record(m: &CueMessage) -> [u8; 0x19] {
        let words = [order_word(m.order), 0, m.category, 0, (-1.0f32).to_bits(), m.cue];
        let mut b = [0u8; 0x19];
        for (i, w) in words.iter().enumerate() {
            b[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
        }
        b
    }

    fn header_of(count: usize) -> Vec<u8> {
        let mut h = vec![0u8; 0x28];
        h[..4].copy_from_slice(&(count as u32).to_le_bytes());
        h
    }

    /// The first queue as the exe left it against the port's `messages`: the count, the header beyond it, the first record and its
    /// consumer-bit byte.
    fn check_first_queue(case: u32, t: &SoundTranslator, header: &[u8], record: &[u8], flag: &[u8]) {
        assert!(t.messages.len() <= 1, "case {case}: one handler call posts at most one record");
        assert_eq!(header, &header_of(t.messages.len())[..], "case {case}: the first queue's count and header");
        let want = t.messages.first().map_or([0u8; 0x20], message_record);
        assert_eq!(record, &want[..], "case {case}: the first queue's record");
        assert_eq!(flag, &[0u8][..], "case {case}: the record's consumer-bit byte");
    }

    /// The second queue against `cue_messages`; the 3 bytes of stack residue after byte `+0x18` are not compared.
    fn check_second_queue(case: u32, t: &SoundTranslator, header: &[u8], record: &[u8], flag: &[u8]) {
        assert!(t.cue_messages.len() <= 1, "case {case}: one handler call posts at most one cue record");
        assert_eq!(header, &header_of(t.cue_messages.len())[..], "case {case}: the second queue's count and header");
        match t.cue_messages.first() {
            Some(m) => assert_eq!(&record[..0x19], &cue_record(m)[..], "case {case}: the second queue's record"),
            None => assert!(record.iter().all(|&b| b == 0), "case {case}: no second-queue record was written"),
        }
        assert_eq!(flag, &[0u8][..], "case {case}: the second queue's consumer-bit byte");
    }

    /// A source that answers `SoundEffect` lookups in the order they are asked, as the exe's stub answered, and notes the keys.
    struct Asked {
        answers: RefCell<VecDeque<Option<u32>>>,
        keys: RefCell<Vec<u32>>,
    }

    impl SoundSource for Asked {
        fn character(&self) -> u32 {
            0
        }
        fn weapon_owner(&self, _: u32) -> u32 {
            0
        }
        fn primaries(&self, _: u32) -> Vec<u32> {
            Vec::new()
        }
        fn sound_effect(&self, key: u32) -> Option<SoundEffectRow> {
            self.keys.borrow_mut().push(key);
            let word = self.answers.borrow_mut().pop_front().flatten()?;
            Some(SoundEffectRow { sound_set: word, engine: 0, creation_event: 0, creation_probability: 0.0, bank: 0 })
        }
        fn position(&self, _: u32) -> Option<Vec3> {
            None
        }
        fn seat_vehicle(&self, _: u32) -> u32 {
            0
        }
        fn seat_driver(&self, _: u32) -> Option<bool> {
            None
        }
        fn character_vehicle(&self) -> Option<(u32, bool)> {
            None
        }
        fn engine_reading(&self, _: u32) -> Option<Reading> {
            None
        }
        fn engine_vehicles(&self) -> Vec<u32> {
            Vec::new()
        }
        fn held_weapon(&self, _: u32) -> u32 {
            0
        }
        fn ground_surface(&self, _: u32) -> Option<u32> {
            None
        }
    }

    fn load(text: &str, function: &str, name_ends: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(v.header("name").is_some_and(|n| n.ends_with(name_ends)), "vectors file is for another spec");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        v
    }

    /// `0x005FCC00`: the five arms (Swim from scuba, Swim from another, scuba, another from Swim, and nothing) over 58 rows. Captures:
    /// 0 eax (the caller does not read it: the handler leaves the last wildcard it loaded), 1..3 the first queue, 4..6 the second.
    #[test]
    fn fn_005fcc00_stance_cue() {
        let v = load(include_str!("../tests/fn_vectors/005fcc00.vec"), "0x005fcc00", "stance_cue");
        assert_eq!(v.cases.len(), 58);
        let (mut rise, mut surface, mut dive, mut none) = (0, 0, 0, 0);
        for c in &v.cases {
            let rec = c.inputs[0].as_slice();
            let mut t = SoundTranslator::default();
            t.stance_cue(&StateTransition { guid: word(rec, 0), stance: word(rec, 4), action: word(rec, 8), old_stance: word(rec, 12), old_action: 0, word_14: 0 });
            check_first_queue(c.index, &t, &c.outputs[1], &c.outputs[2], &c.outputs[3]);
            check_second_queue(c.index, &t, &c.outputs[4], &c.outputs[5], &c.outputs[6]);
            match t.messages.first().map(|m| m.action) {
                Some(ACTION_SCUBA_RISE) => rise += 1,
                Some(ACTION_WATER_SURFACE) => surface += 1,
                Some(ACTION_SCUBA_DIVE) => dive += 1,
                Some(other) => panic!("case {}: action 0x{other:08X}", c.index),
                None => none += 1,
            }
        }
        assert!(rise >= 2 && surface >= 5 && dive >= 4 && none >= 20, "arms reached: rise {rise} surface {surface} dive {dive} none {none}");
    }

    /// `0x005FED10` over one of its vectors files: the order of the two lookups (the exe's recorded `eax` keys, `ecx` the table), the
    /// kinds, and the record. `other_row` and `entity_row` say which of the two lookups the file's stub answered with a row; the
    /// answers go to the port's lookups in the order asked. Answers how many records of each action the file posted: kind 1, kind 2,
    /// kinds 3 and 4.
    fn pair_link_file(text: &str, name: &str, other_row: bool, entity_row: bool, cases: usize) -> [usize; 3] {
        let v = load(text, "0x005fed10", name);
        assert_eq!(v.cases.len(), cases, "{name}");
        let mut posted = [0usize; 3];
        for c in &v.cases {
            let msg = c.inputs[0].as_slice();
            // the rows' word 0 as the case wrote them: row_a is the first lookup's (the other entity's), row_b the second's
            let mut globals = c.inputs[1..].iter().map(|g| word(g, 0));
            let first = if other_row { globals.next() } else { None };
            let second = if entity_row { globals.next() } else { None };
            let source = Asked { answers: RefCell::new(VecDeque::from([first, second])), keys: RefCell::new(Vec::new()) };
            let mut t = SoundTranslator::default();
            t.pair_link(&PairLink { entity: word(msg, 0), other: word(msg, 4), kind: word(msg, 8) }, &source);
            // outputs: 0 eax, 1 the recorded calls, 2 the queue's header, 3 its record, 4 its consumer-bit byte
            check_first_queue(c.index, &t, &c.outputs[2], &c.outputs[3], &c.outputs[4]);
            let calls = c.outputs[1].as_slice();
            let n = word(calls, 0) as usize;
            let keys = source.keys.borrow();
            assert_eq!(keys.len(), n, "{name} case {}: the lookups asked", c.index);
            for (i, key) in keys.iter().enumerate() {
                let at = 4 + 16 * i;
                assert_eq!((word(calls, at + 8), word(calls, at + 12)), (*key, SOUND_EFFECT_TABLE), "{name} case {}: lookup {i}", c.index);
            }
            if let Some(m) = t.messages.first() {
                let slot = match m.action {
                    ACTION_LINK_KIND_1 => 0,
                    ACTION_LINK_KIND_2 => 1,
                    _ => 2,
                };
                posted[slot] += 1;
                assert_eq!(m.order == Order::Stop, word(msg, 8) == 4, "{name} case {}: only kind 4 stops", c.index);
            }
        }
        posted
    }

    /// Both rows present: 37 rows (every kind 0 to 5 and the edge words, the shared words 0, 0xFFFFFFFF and the wildcard in the rows).
    #[test]
    fn fn_005fed10_rows_pair_link() {
        let posted = pair_link_file(include_str!("../tests/fn_vectors/005fed10_rows.vec"), "rows_both", true, true, 37);
        assert!(posted[0] >= 2 && posted[1] >= 2 && posted[2] >= 4, "kinds reached: {posted:?}");
    }

    /// The other entity's row missing (the first lookup answers 0): its third key is the wildcard.
    #[test]
    fn fn_005fed10_rows_other_missing_pair_link() {
        let posted = pair_link_file(include_str!("../tests/fn_vectors/005fed10_rows_other_missing.vec"), "rows_other_missing", false, true, 7);
        assert_eq!(posted, [1, 1, 3], "kinds 1 and 2 once; kind 3 and kind 4 (twice)");
    }

    /// The entity's own row missing (the second lookup answers 0): its SoundSet is the wildcard.
    #[test]
    fn fn_005fed10_rows_entity_missing_pair_link() {
        let posted = pair_link_file(include_str!("../tests/fn_vectors/005fed10_rows_entity_missing.vec"), "rows_entity_missing", true, false, 7);
        assert_eq!(posted, [1, 1, 3], "kinds 1 and 2 once; kind 3 and kind 4 (twice)");
    }

    /// Neither row present: both words are the wildcard; the post is made all the same.
    #[test]
    fn fn_005fed10_rows_none_pair_link() {
        let posted = pair_link_file(include_str!("../tests/fn_vectors/005fed10_rows_none.vec"), "rows_none", false, false, 7);
        assert_eq!(posted, [1, 1, 3], "kinds 1 and 2 once; kind 3 and kind 4 (twice)");
    }

    /// The hashes the doc comments name hash from their names, and the stances from the census.
    #[test]
    fn the_named_hashes_are_the_hashes_of_their_names() {
        use mercs2_formats::hash::pandemic_hash_m2 as h;
        assert_eq!(STANCE_SWIM, h("Swim"));
        assert_eq!(STANCE_SCUBA, h("scuba"));
        assert_eq!(ACTION_SCUBA_RISE, h("scuba_rise"));
        assert_eq!(ACTION_SCUBA_DIVE, h("scuba_dive"));
        assert_eq!(ACTION_WATER_SURFACE, h("water_surface"));
        assert_eq!(CUE_UNDERWATER_AMBIENCE, h("underwater_ambience"));
        assert_eq!(ACTION_LINK_KIND_3_4, h("trailer_attach"));
    }

    // OPEN 0x00603D20: no test calls `perform` with a cue record, so what a start and a stop of the second queue do to the audio
    // engine is untested. Read, not run: the exe's stop passes over a link whose cue is in state 2 or 3 (`0x00603DD0..0x00603DDD`) and
    // walks on; `perform_cue` takes the first handle `cue_is_playing` answers for, which a released cue still fading is. Start,
    // stop, start, stop inside the fade: the exe ends the second cue, the port calls `stop_sound` on the first again.

    /// The stance cue's posts land on the translator's two queues with their orders, and a full second queue drops the post. The
    /// sound player's side (`perform`) is not run here.
    #[test]
    fn the_stance_cue_posts_reach_the_translators_queues() {
        let mut t = SoundTranslator::default();
        t.stance_cue(&StateTransition { guid: 7, stance: STANCE_SCUBA, old_stance: STANCE_SWIM, ..StateTransition::default() });
        t.stance_cue(&StateTransition { guid: 7, stance: STANCE_SWIM, old_stance: STANCE_SCUBA, ..StateTransition::default() });
        assert_eq!(
            t.cue_messages,
            [
                CueMessage { order: Order::Start, category: CATEGORY_AMBIENT, cue: CUE_UNDERWATER_AMBIENCE },
                CueMessage { order: Order::Stop, category: CATEGORY_AMBIENT, cue: CUE_UNDERWATER_AMBIENCE },
            ]
        );
        assert_eq!(t.messages.iter().map(|m| m.action).collect::<Vec<_>>(), [ACTION_SCUBA_DIVE, ACTION_SCUBA_RISE]);
        for _ in 0..CUE_MESSAGES {
            t.post_cue(CueMessage { order: Order::Start, category: CATEGORY_AMBIENT, cue: 1 });
        }
        assert_eq!(t.cue_messages.len(), CUE_MESSAGES, "a full queue drops the post");
    }
}
