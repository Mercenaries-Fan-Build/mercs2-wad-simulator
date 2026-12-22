//! The sound translator (`FUN_005FDA10`): engine events become cues started and stopped on objects.
//!
//! The exe's master sound update (`0x005FAA30`) runs, in order, the bank tick (`FUN_00601DD0`), the music, the
//! translator over its 14 event queues, then the consumer `FUN_005FD5F0`. A handler names no cue. It posts
//! `{order, object, category, SoundEffect word 0, action, third key}` (`FUN_00423AC0`), and the consumer looks the
//! cue up in the `Sounds` tables ([`SoundTables::cue`]) and starts or stops it on the object (`FUN_005FD760`).
//!
//! Ported: the weapon event queue `0x01271990` (handler `FUN_005FEF40`), the link-event queue `0x011CA560` (handler
//! `FUN_005FE880`: a vehicle's engine starts and stops with its driver) and the orders they post, start and stop. The
//! other queues and the orders 2 and 3 (toggle pause, stop all) are not. Two posts come from outside the queues: an object with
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
use crate::subscriber_queue::LinkEvent;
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
