//! Weapon events through the sound translator to the mixer, on the retail data.
//!
//! The expected values are retail's: the wanted banks are the new-game capture's table (`+0x728` of the bank manager
//! `[0x015386B4]`), and the cues are the `Sounds` tables' rows for each weapon's sound set.
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by the repo-root
//! `.mercs2-local.toml`, and fails when it is absent.

use std::{cell::RefCell, rc::Rc};

use mercs2_engine::asset::AssetSource;
use mercs2_engine::audio::banks::{WantedBank, OWNER_WEAPON, TYPE_SOUNDBANK, TYPE_WAVEBANK};
use mercs2_engine::audio::Listener;
use mercs2_engine::combat::components::RuntimeInventory;
use mercs2_engine::combat::firing::{EVENT_FIRED, EVENT_TRIGGER_PRESSED, EVENT_TRIGGER_RELEASED};
use mercs2_engine::script::EngineHost;
use mercs2_engine::script_host::GameScriptHost;

type Stream = Rc<RefCell<mercs2_engine::game_world::StreamingWorld>>;

const CARBINE: u32 = 0x8000_7212;
/// `wpn_combatrifle`, the Carbine's bank.
const CARBINE_BANK: u32 = 0x5033_3181;
const CARBINE_OWN_SHOT: u32 = 0x33A0_71CC;
/// The own shot's layer for sound region 0.
const REGION_LAYER: u32 = 0x0BB3_1676;
const CARBINE_SHOT: u32 = 0x1FC5_1B48;
const MINIGUN: u32 = 0x8000_6EAE;
const MINIGUN_BANK: u32 = 0xA08D_A55A;
const MINIGUN_HELD: u32 = 0x2B5D_D674;
const MINIGUN_OWN_HELD: u32 = 0xA51B_442A;
const SOMEONE_ELSE: u32 = 0x4001_2345;
const POS: [f32; 3] = [2305.8, -33.7, 1516.1];
const DT: f32 = 1.0 / 30.0;

struct Rig {
    host: Rc<RefCell<GameScriptHost>>,
    stream: Stream,
    hero: u32,
}

impl Rig {
    /// A host on the retail stack with the sound tables and the shared weapon bank loaded, and a hero with an inventory.
    fn new() -> Rig {
        let path = mercs2_formats::game_paths::local_config_vz_wad(std::path::Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
        let path = path.to_str().expect("UTF-8 path").to_string();
        let mut assets = AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
        let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
        let data = mercs2_engine::game_world::load_streaming_world_data(&path, templates, &mercs2_engine::render::LoadProgress::new(8)).unwrap_or_else(|e| panic!("{e}"));
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        let (guids, ecs) = (host.borrow().guids(), Rc::new(RefCell::new(mercs2_core::World::new())));
        host.borrow_mut().attach_world(ecs.clone());
        // The join (`mrxplayer.lua:193`): without it there is no local player, so no character of theirs.
        let lua = mercs2_engine::script::ScriptHost::bare().expect("a script host");
        lua.register_engine(host.clone()).expect("the bindings");
        lua.exec("Player.BindToLocal(0, 0)", "@join").expect("the join");
        let stream = data.into_streaming_world(guids.clone(), Some(ecs.clone()), Rc::new(RefCell::new(0)), mercs2_engine::scene::WorldScope::new()).1;
        let stream = Rc::new(RefCell::new(stream));
        {
            let mut h = host.borrow_mut();
            h.attach_stream(stream.clone());
            h.attach_sound_assets(Rc::new(RefCell::new(assets)));
            for table in ["Sounds", "SoundsAppendix"] {
                h.request_sound_table(table, "animationtable", true);
            }
            for wave in [false, true] {
                assert!(h.sound_bank_op_with_callback("wpn_shared", wave, true, 1));
            }
            h.audio().borrow_mut().set_listener(0, Listener::from_record(POS.into(), [0.0, 0.0, 0.0, 1.0], POS.into(), 0.0));
            h.audio().borrow_mut().set_rng_seed(1);
        }
        stream.borrow_mut().step_headless(POS, &|_| false).unwrap_or_else(|e| panic!("{e}"));
        let hero = u32::try_from(host.borrow().hero_key()).expect("a 32-bit key");
        for character in [hero, SOMEONE_ELSE] {
            guids.borrow_mut().set_scene(character, mercs2_core::SceneRow { pos: POS, quat: [0.0, 0.0, 0.0, 1.0], template: 0, state: 2 });
            let e = ecs.borrow_mut().spawn((RuntimeInventory::default(),));
            host.borrow().bind_entity(u64::from(character), e);
        }
        let rig = Rig { host, stream, hero };
        rig.frames(2);
        rig
    }

    fn spawn(&self, template: u32) -> u32 {
        let mut s = self.stream.borrow_mut();
        let key = s.spawn_unit(template, POS, [0.0, 0.0, 0.0, 1.0], 1).unwrap_or_else(|e| panic!("{e}")).expect("a key");
        s.physics_headless().unwrap_or_else(|e| panic!("{e}"));
        s.collision_headless().unwrap_or_else(|e| panic!("{e}"));
        key
    }

    /// The sound half of `n` game frames, in the game's order (`world.rs`). Returns the loudest mixed sample.
    fn frames(&self, n: usize) -> i32 {
        let audio = self.host.borrow().audio();
        let mut peak = 0;
        for _ in 0..n {
            self.host.borrow_mut().serve_sound_banks().unwrap_or_else(|e| panic!("{e}"));
            let (mut seats, havok) = (mercs2_engine::subscriber_queue::LinkQueueGame::default(), mercs2_engine::physics::hkp::HavokWorld::default());
            self.host.borrow_mut().update_sound_events(&mut seats, &havok, DT).unwrap_or_else(|e| panic!("{e}"));
            self.host.borrow().update_sound_emitters(DT);
            audio.borrow_mut().tick(DT);
            let mix = audio.borrow_mut().render(1600);
            peak = peak.max(mix.iter().map(|s| i32::from(*s).abs()).max().unwrap_or(0));
        }
        peak
    }

    /// `Human.Inventory.SetAllWeapons`: the weapon is given, readied and hung on `character`.
    fn give(&self, weapon: u32, character: u32) {
        assert!(self.host.borrow_mut().inventory_set_weapons(u64::from(character), vec![u64::from(weapon)]), "the loadout applied");
    }

    fn post(&self, weapon: u32, event: u32, owner: u32) {
        self.host.borrow_mut().post_weapon_event([weapon, event, 0, owner]);
    }

    fn cues(&self, object: u32) -> Vec<u32> {
        self.host.borrow().audio().borrow().object_cues(u64::from(object))
    }

    fn loaded(&self, bank: u32) -> bool {
        self.host.borrow().audio().borrow().bank_loaded_by_hash(bank)
    }

    fn weapon_wants(&self) -> Vec<WantedBank> {
        self.host.borrow().audio().borrow().banks.wanted().into_iter().filter(|w| w.owner == OWNER_WEAPON).collect()
    }
}

/// The hero is given the startup Carbine: the wanted banks become the new-game capture's, the bank comes in, and the
/// hero's shot changes from the one everybody's shot plays to its own layers. Controls: no bank before, silence without
/// a shot, and another character readying the same gun wants nothing.
#[test]
fn the_heros_carbine_loads_its_bank_and_plays_its_own_shot() {
    let rig = Rig::new();
    let carbine = rig.spawn(CARBINE);

    let other = rig.spawn(CARBINE);
    rig.give(other, SOMEONE_ELSE);
    rig.frames(5);
    assert!(rig.weapon_wants().is_empty(), "another character's weapon");
    assert!(!rig.loaded(CARBINE_BANK));

    rig.post(carbine, EVENT_FIRED, rig.hero);
    let peak = rig.frames(1);
    assert_eq!(rig.cues(carbine), [CARBINE_SHOT], "without its bank the hero's shot is everybody's");
    assert!(peak.max(rig.frames(3)) > 0, "audible");
    rig.frames(300);
    assert!(rig.cues(carbine).is_empty(), "the shot has ended");

    rig.give(carbine, rig.hero);
    rig.frames(1);
    let want = [TYPE_SOUNDBANK, TYPE_WAVEBANK].map(|type_hash| WantedBank { hash: CARBINE_BANK, type_hash, owner: OWNER_WEAPON });
    assert_eq!(rig.weapon_wants(), want, "the new-game capture's table");
    rig.frames(300);
    assert!(rig.loaded(CARBINE_BANK));

    assert_eq!(rig.frames(30), 0, "the trigger up is silent");
    assert!(rig.cues(carbine).is_empty());
    rig.post(carbine, EVENT_FIRED, rig.hero);
    let peak = rig.frames(1);
    assert_eq!(rig.cues(carbine), [CARBINE_OWN_SHOT, REGION_LAYER]);
    assert!(peak.max(rig.frames(3)) > 0, "audible");
}

/// Another character's shot is one cue, with or without the hero's bank.
#[test]
fn anyone_elses_shot_is_one_cue() {
    let rig = Rig::new();
    let carbine = rig.spawn(CARBINE);
    for type_hash in [TYPE_SOUNDBANK, TYPE_WAVEBANK] {
        rig.host.borrow().audio().borrow_mut().wanted_bank_add(CARBINE_BANK, type_hash, OWNER_WEAPON);
    }
    rig.frames(4);
    assert!(rig.loaded(CARBINE_BANK));
    rig.post(carbine, EVENT_FIRED, SOMEONE_ELSE);
    rig.frames(1);
    assert_eq!(rig.cues(carbine), [CARBINE_SHOT]);
}

/// Held fire loops from the press to the release. The control is the same wait without the release.
#[test]
fn a_held_minigun_loops_until_the_release() {
    let rig = Rig::new();
    let gun = rig.spawn(MINIGUN);
    for type_hash in [TYPE_SOUNDBANK, TYPE_WAVEBANK] {
        rig.host.borrow().audio().borrow_mut().wanted_bank_add(MINIGUN_BANK, type_hash, OWNER_WEAPON);
    }
    rig.frames(4);
    assert!(rig.loaded(MINIGUN_BANK));
    for (owner, held) in [(SOMEONE_ELSE, MINIGUN_HELD), (rig.hero, MINIGUN_OWN_HELD)] {
        rig.post(gun, EVENT_TRIGGER_PRESSED, owner);
        rig.frames(1);
        assert_eq!(rig.cues(gun), [held]);
        assert!(rig.frames(300) > 0, "ten seconds on");
        assert_eq!(rig.cues(gun), [held], "still held");
        rig.post(gun, EVENT_TRIGGER_RELEASED, owner);
        rig.frames(30);
        assert!(!rig.cues(gun).contains(&held), "released");
        rig.frames(300);
        assert!(rig.cues(gun).is_empty(), "the tails have ended: {:08X?}", rig.cues(gun));
    }
}

/// The fourth live copy of a cue on one gun stops the oldest.
#[test]
fn rapid_fire_keeps_three_copies() {
    let rig = Rig::new();
    let carbine = rig.spawn(CARBINE);
    let mut most = 0;
    for _ in 0..12 {
        rig.post(carbine, EVENT_FIRED, SOMEONE_ELSE);
        rig.frames(1);
        most = most.max(rig.cues(carbine).len());
    }
    assert_eq!(most, 3);
}
