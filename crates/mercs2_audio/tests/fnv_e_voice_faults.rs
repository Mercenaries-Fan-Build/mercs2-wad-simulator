//! Faults of the engine's voices, through its public calls: a pause and a stop of one cue (`0x00835680`,
//! `0x00835720`), a sound whose wave cannot be made (`0x00837830`, `0x00836C70`), when a wave's source is made, and what
//! is left once every cue has ended.
//!
//! The bank is authored here. Its group priorities are the values the shipped soundbanks use.

use mercs2_audio::decks::MusicCues;
use mercs2_audio::encode::{build_general, CueBodySpec, CueDef, GroupFormSpec, GroupHeadParams, GroupSpec, MultiGroupParams, Pcm16, TablesSpec, WaveSpec};
use mercs2_audio::multitrack::{Automation, MultiTrackCue, Sound, SoundEntry, Track};
use mercs2_audio::sounddb::SoundDb;
use mercs2_audio::wave::{DecodedClip, StreamRange, Wavebank};
use mercs2_audio::{AudioEngine, CueHandle, MixerConfig, VoiceId};
use mercs2_core::glam::Vec3;
use mercs2_core::random::Lcg;
use mercs2_formats::hash::pandemic_hash_m2 as m2;

const BANK: &str = "fnv_e_voice_faults";
const DT: f32 = 1.0 / 30.0;

/// `(cue name, group priority, loops for ever, positional)`; every wave is 4 s long.
const CUES: [(&str, f32, bool, bool); 6] = [
    ("quiet", 0.3, false, false),
    ("quiet_loop", 0.3, true, false),
    ("filler_loop", 0.95, true, false),
    ("speech", 0.98, false, false),
    ("placed", 0.5, false, true),
    ("placed_loop", 0.5, true, true),
];

fn group(priority: f32, looping: bool, positional: bool) -> GroupSpec {
    let head = GroupHeadParams {
        unknown_10: priority,
        unknown_14: u32::from(positional),
        min_distance: 10.0,
        max_distance: 100.0,
        unknown_20: 1.0,
        distance_exponent: 1.0,
        doppler_scale: 1.0,
    };
    let form = if looping {
        let params = MultiGroupParams {
            byte_2c: 0xFF,
            selection: 0,
            byte_2f: 0,
            unknown_30: 0.0,
            unknown_34: 0.0,
            unknown_3c: 0.0,
            unknown_40: 0.0,
            word_48: 0,
            floats_4c: [0.0, 1.0, 1.0, 0.0, 0.0, 0.0],
            unknown_64: 0.0,
        };
        GroupFormSpec::Multi { params, waves: vec![(0, 1.0)] }
    } else {
        GroupFormSpec::Single { wave: 0, gain: 1.0, unknown_30: 0.0, weight: 1.0 }
    };
    GroupSpec { sound_id: 1, category: "sfx".into(), head, form }
}

/// A one-shot on the resident wave of the bank (wave 1), `priority` as [`group`].
fn resident_one_shot(priority: f32) -> GroupSpec {
    let mut g = group(priority, false, false);
    g.form = GroupFormSpec::Single { wave: 1, gain: 1.0, unknown_30: 0.0, weight: 1.0 };
    g
}

/// A one-shot that starts `delay_s` after its sound fires: a multi-wave group without a loop (`byte_2c` 0) whose delay
/// is `unknown_3c` (`engine.rs:886`, the instance's `delay_a`), with `unknown_40` (`delay_b`) 0.
fn delayed_one_shot(priority: f32, delay_s: f32) -> GroupSpec {
    let mut g = group(priority, false, false);
    let params = MultiGroupParams {
        byte_2c: 0,
        selection: 0,
        byte_2f: 0,
        unknown_30: 0.0,
        unknown_34: 0.0,
        unknown_3c: delay_s,
        unknown_40: 0.0,
        word_48: 0,
        floats_4c: [0.0, 1.0, 1.0, 0.0, 0.0, 0.0],
        unknown_64: 0.0,
    };
    g.form = GroupFormSpec::Multi { params, waves: vec![(0, 1.0)] };
    g
}

/// A one-track cue playing group `index` at `start_s`.
fn body(index: usize, start_s: f32) -> CueBodySpec {
    let sound = Sound {
        slot: 0,
        byte_01: 2,
        byte_02: 2,
        selection: 1,
        start_s,
        entries: vec![SoundEntry { soundbank: m2(BANK), group_index: index as u16, unknown_06: 0, weight: 1.0 }],
    };
    CueBodySpec::MultiTrack(MultiTrackCue {
        byte_10: 0,
        sound_slots: 1,
        unknown_18: 1.0,
        unknown_1c: -1.0,
        unknown_20: -1.0,
        unknown_24: 0.0,
        events: Vec::new(),
        curves: Vec::new(),
        tracks: vec![Track { byte_00: 0, unknown_04: -1.0, unknown_08: -1.0, automation: Vec::new(), sounds: vec![sound] }],
        params: Vec::new(),
    })
}

/// A cue that loops once, 0.5 s long, whose one track has no sound and starts the cue `placed_loop` when it is done.
fn looping_parent() -> CueBodySpec {
    let child = Automation::Kind7 { start_bits: 0, cue: m2("placed_loop") };
    CueBodySpec::MultiTrack(MultiTrackCue {
        byte_10: 1,
        sound_slots: 0,
        unknown_18: 1.0,
        unknown_1c: 0.0,
        unknown_20: 0.5,
        unknown_24: 0.0,
        events: Vec::new(),
        curves: Vec::new(),
        tracks: vec![Track { byte_00: 0, unknown_04: -1.0, unknown_08: -1.0, automation: vec![child], sounds: Vec::new() }],
        params: Vec::new(),
    })
}

/// An engine holding the bank: the cues of [`CUES`], `late_loop`, which plays `quiet_loop`'s sound 0.2 s after it
/// starts, and `looping_parent` ([`looping_parent`]). Wave 1 is the resident clip `resident_once` plays, and
/// `late_filler` is `filler_loop`'s sound 0.2 s after it starts, `delayed_speech` a one-shot that starts 0.5 s after
/// its sound fires ([`delayed_one_shot`]).
fn engine() -> AudioEngine {
    let mut groups: Vec<GroupSpec> = CUES.iter().map(|&(_, priority, looping, positional)| group(priority, looping, positional)).collect();
    groups.push(resident_one_shot(0.3));
    groups.push(delayed_one_shot(0.98, 0.5));
    let def = |name: &str, body| CueDef { name: name.into(), guid: m2(name), byte_06: 0, gain: 1.0, body };
    let mut cues: Vec<CueDef> = CUES.iter().enumerate().map(|(i, c)| def(c.0, body(i, 0.0))).collect();
    cues.push(def("late_loop", body(1, 0.2)));
    cues.push(def("looping_parent", looping_parent()));
    cues.push(def("late_filler", body(2, 0.2)));
    cues.push(def("delayed_speech", body(7, 0.0)));
    cues.push(def("resident_once", body(6, 0.0)));
    let spec = TablesSpec {
        name: BANK.into(),
        hash: m2(BANK),
        waves: vec![
            WaveSpec { clip_hash: 1, pcm: Pcm16 { channels: 1, sample_rate: 22050, samples: vec![1000; 22050 * 4] } },
            WaveSpec { clip_hash: 2, pcm: Pcm16 { channels: 1, sample_rate: 22050, samples: vec![1000; 22050 * 4] } },
        ],
        groups,
        cues,
    };
    let enc = build_general(&spec).expect("the bank builds").to_bytes().expect("the bank encodes");
    let mut eng = AudioEngine::new(MixerConfig { sample_rate: 44100, channels: 2 });
    eng.set_rng_seed(7);
    eng.set_sounddb(SoundDb::parse(&enc.sounddb).expect("sounddb"));
    eng.load_soundbank(&enc.soundbank).expect("soundbank");
    eng.load_wavebank(&enc.wavebank).expect("wavebank");
    eng
}

fn frames(eng: &mut AudioEngine, n: usize) {
    for _ in 0..n {
        eng.tick(DT);
        eng.render(1470);
    }
}

fn cue(eng: &mut AudioEngine, name: &str, position: Option<Vec3>) -> CueHandle {
    eng.cue_sound(m2(name), position).unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn voice(eng: &AudioEngine, h: CueHandle) -> Option<VoiceId> {
    eng.cue_voices(h).first().copied()
}

/// Whether the cue's sound holds one of the 64 waves.
fn heard(eng: &AudioEngine, h: CueHandle) -> bool {
    voice(eng, h).is_some_and(|v| eng.pool.holds_wave(v))
}

/// No cue, voice, wave or mixer source is left.
fn assert_nothing_left(eng: &AudioEngine, handles: &[CueHandle]) {
    assert!(handles.iter().all(|&h| !eng.cue_is_playing(h)), "a cue is still there");
    assert_eq!(eng.pool.active_count(), 0, "a voice is still in use");
    assert_eq!(eng.pool.waves_in_use(), 0, "a wave is still held");
    assert_eq!(eng.mixer.active_sources(), 0, "a source is still attached");
}

/// An empty game folder of this test's own with one silent stream file, `speech`, about 4 s long.
fn game_dir(test: &str) -> std::path::PathBuf {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("fnv_e_voice_faults").join(test);
    std::fs::create_dir_all(dir.join("Data")).expect("a game folder");
    std::fs::write(dir.join("Data").join("speech"), vec![0u8; BLOCKS * 36]).expect("a stream file");
    for k in 0..6 {
        std::fs::write(dir.join("Data").join(format!("s{k}")), [0u8; 72]).expect("a stream file");
    }
    dir
}

/// The 64-sample blocks of the streamed wave.
const BLOCKS: usize = 1400;

/// Replace the bank's wave 0 by one streamed from `speech`, for every wave made from now on. Wave 1 stays resident.
fn stream_the_wave(eng: &mut AudioEngine) {
    let range = StreamRange { offset: 0, size: (BLOCKS * 36) as u32, length: (BLOCKS * 128) as u32 };
    let clip = DecodedClip { clip_hash: 1, channels: 1, sample_rate: 22050, samples: Vec::new(), stream: Some(range) };
    let resident = DecodedClip { clip_hash: 2, channels: 1, sample_rate: 22050, samples: vec![1000; 22050 * 4], stream: None };
    eng.register_wavebank(Wavebank { self_hash: m2(BANK), stream_name: Some("speech".into()), clips: vec![clip, resident] });
}

// ---- the shipped banks, thousands of random calls --------------------------------------------------

/// Game-gated: the install is the one the repo-root `.mercs2-local.toml` or `MERCS2_GAME_DIR` names.
#[cfg(feature = "retail")]
mod soak {
    use std::fs::File;

    use mercs2_audio::decks::MusicCues;
    use mercs2_audio::sounddb::{SoundDb, ASSET_TYPE_SOUNDDB};
    use mercs2_audio::stream::{AUDIO_DIR, REGION_NODES};
    use mercs2_audio::engine::Held;
    use mercs2_audio::{AudioEngine, CueHandle, Listener, MixerConfig, VoPriority};
    use mercs2_core::glam::Vec3;
    use mercs2_core::random::Lcg;
    use mercs2_formats::ffcs::load_ffcs_archive;
    use mercs2_formats::sges::decompress_block;
    use mercs2_formats::types::{TYPE_HASH_SOUNDBANK, TYPE_HASH_WAVEBANK, TYPE_ID_SOUNDBANK, TYPE_ID_WAVEBANK};
    use mercs2_formats::ucfx::{extract_data_chunk, walk_decompressed_block};

    /// The shipped sound banks of `vz.wad` and `English.wad` with the three stream files open, and every cue's guid.
    fn shipped() -> (AudioEngine, Vec<u32>) {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let vz = mercs2_formats::game_paths::local_config_vz_wad(root).unwrap_or_else(|e| panic!("{e}"));
        let data = vz.parent().expect("data folder");
        let mut eng = AudioEngine::new(MixerConfig { sample_rate: 22050, channels: 2 });
        eng.set_rng_seed(5);
        let mut catalog = SoundDb::default();
        for path in [vz.clone(), data.join("English.wad")] {
            let mut f = File::open(&path).unwrap_or_else(|e| panic!("open {}: {e}", path.display()));
            let size = f.metadata().expect("wad metadata").len();
            let arch = load_ffcs_archive(&mut f, size).expect("FFCS archive");
            let mut blocks: Vec<u16> = arch
                .aset
                .iter()
                .filter(|a| [TYPE_ID_WAVEBANK, TYPE_ID_SOUNDBANK, 13].contains(&a.type_id))
                .map(|a| a.block_index())
                .collect();
            blocks.sort_unstable();
            blocks.dedup();
            for b in blocks {
                let dec = decompress_block(&mut f, &arch.indx, b).unwrap_or_else(|e| panic!("block {b}: {e}"));
                let (parsed, _) = walk_decompressed_block(&dec, "fnv_e_voice_faults");
                for (i, e) in parsed.entries.iter().enumerate() {
                    if ![TYPE_HASH_WAVEBANK, TYPE_HASH_SOUNDBANK, ASSET_TYPE_SOUNDDB].contains(&e.type_hash) {
                        continue;
                    }
                    let body = extract_data_chunk(&parsed.containers[i]).expect("a data chunk");
                    if e.type_hash == TYPE_HASH_WAVEBANK {
                        eng.load_wavebank(&body).expect("wavebank loads");
                    } else if e.type_hash == TYPE_HASH_SOUNDBANK {
                        eng.load_soundbank(&body).expect("soundbank loads");
                    } else {
                        catalog.merge(&SoundDb::parse(&body).expect("sounddb"));
                    }
                }
            }
        }
        let cues = catalog.cues.iter().map(|c| c.guid).collect();
        eng.set_sounddb(catalog);
        eng.set_game_dir(data.parent().expect("the install folder").to_path_buf());
        for (file, alias) in [("vo_stream.english.pws", "vo_stream.pws"), ("music.pws", "music.pws"), ("ambience.pws", "ambience.pws")] {
            eng.open_stream_file(&format!("{AUDIO_DIR}\\{file}"), alias).unwrap_or_else(|e| panic!("{e}"));
        }
        (eng, cues)
    }

    /// The cues of each kind, so that a rare kind is drawn as often as a common one.
    fn kinds(eng: &AudioEngine, guids: &[u32]) -> Vec<(&'static str, Vec<u32>)> {
        let names = ["loop", "one shot", "positional", "2D", "streamed", "resident", "single-track", "multi-track", "timed", "several sounds", "several waves"];
        let mut kinds: Vec<(&'static str, Vec<u32>)> = names.iter().map(|&n| (n, Vec::new())).collect();
        let db = eng.sounddb.cues.clone();
        for &guid in guids {
            let entry = db.iter().find(|c| c.guid == guid).expect("in the catalogue");
            let Ok(r) = eng.resolve_cue(entry) else { continue };
            let choices = || r.sounds.iter().flat_map(|s| s.choices.iter());
            let streamed = r.waves().any(|w| eng.clip(w.wavebank, w.index).is_ok_and(|c| c.stream.is_some()));
            let looping = choices().any(|c| c.loop_byte == 0xFF)
                || r.multitrack.as_ref().is_some_and(|m| m.byte_10 == 0xFF || m.tracks.iter().any(|t| t.byte_00 == 0xFF));
            let positional = choices().any(|c| c.positional);
            let has = [
                looping,
                !looping,
                positional,
                !positional,
                streamed,
                !streamed,
                r.multitrack.is_none(),
                r.multitrack.is_some(),
                r.sounds.iter().any(|s| s.start_s > 0.0),
                r.sounds.len() > 1,
                choices().any(|c| c.waves.len() > 1),
            ];
            for (k, _) in has.iter().enumerate().filter(|(_, &h)| h) {
                kinds[k].1.push(guid);
            }
        }
        kinds
    }

    struct Rng(u64);
    impl Rng {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }
    }

    /// Every cue of `mine` and every child cue they have running.
    fn with_children(eng: &AudioEngine, mine: &[CueHandle]) -> Vec<CueHandle> {
        let mut all = mine.to_vec();
        let mut at = 0;
        while at < all.len() {
            let children = eng.cue_children(all[at]);
            all.extend(children);
            at += 1;
        }
        all
    }

    fn step(eng: &mut AudioEngine, lcg: &mut Lcg, gone: u64) {
        eng.update_object_emitters(0.05, lcg, |o| (o != gone).then(|| Vec3::new(o as f32 * 7.0, 0.0, 0.0)));
        eng.tick(0.05);
        eng.render(1103);
        eng.vo_take_ended();
    }

    fn run(eng: &mut AudioEngine, kinds: &[(&'static str, Vec<u32>)], seed: u64, steps: usize) {
        let mut r = Rng(seed);
        let mut lcg = Lcg::game();
        let mut mine: Vec<CueHandle> = Vec::new();
        let (mut started, mut peak) = (0u64, Held::default());
        for _ in 0..steps {
            let gone = 1 + r.below(12);
            for _ in 0..r.below(5) {
                let (_, list) = &kinds[r.below(kinds.len() as u64) as usize];
                let guid = list[r.below(list.len() as u64) as usize];
                let at = (r.below(3) != 0).then(|| Vec3::new(r.below(200) as f32, 0.0, r.below(40) as f32));
                let h = match r.below(6) {
                    0 | 1 => eng.cue_sound(guid, at).ok(),
                    2 | 3 => eng.cue_sound_on_object(1 + r.below(12), at, guid).ok(),
                    4 => {
                        let h = MusicCues::start_held(eng, guid);
                        if let Some(h) = h.filter(|_| r.below(4) != 0) {
                            MusicCues::release(eng, h);
                        }
                        h
                    }
                    _ => {
                        eng.vo_cue(1 + r.below(3), guid, VoPriority(r.below(6) as i64), true, false);
                        eng.vo.active().and_then(|l| l.playback)
                    }
                };
                if let Some(h) = h {
                    started += 1;
                    mine.push(h);
                }
            }
            for _ in 0..r.below(12) {
                let all = with_children(eng, &mine);
                if all.is_empty() {
                    break;
                }
                let h = all[r.below(all.len() as u64) as usize];
                match r.below(8) {
                    0..=2 => eng.stop_sound(h),
                    3 => MusicCues::set_paused(eng, h, true),
                    4 | 5 => MusicCues::set_paused(eng, h, false),
                    6 => eng.pause_sound(h),
                    _ => {
                        // A stop and a pause inside its fade.
                        eng.stop_sound(h);
                        step(eng, &mut lcg, gone);
                        MusicCues::set_paused(eng, h, true);
                    }
                }
            }
            match r.below(200) {
                0 => eng.set_game_pause(true),
                1..=8 => eng.set_game_pause(false),
                9..=11 => {
                    let at = Vec3::new(r.below(600) as f32, 0.0, 0.0);
                    eng.set_listener(0, Listener { active: true, position: at, ..Listener::default() });
                }
                12 => eng.stop_and_flush_all_sounds(),
                13 => eng.stop_object_endless(1 + r.below(12)),
                14 => eng.toggle_object_cues_held(1 + r.below(12), kinds[0].1[0]),
                15 => {
                    eng.vo_cancel_all();
                }
                16 => eng.set_system_pause(true),
                17..=30 => eng.set_system_pause(false),
                _ => {}
            }
            step(eng, &mut lcg, gone);
            mine.retain(|&h| eng.cue_is_playing(h));
            let held = eng.held();
            assert!(held.cues <= AudioEngine::CUE_CAPACITY, "seed {seed}: {held:?}");
            assert!(held.waves <= 64, "seed {seed}: {held:?}");
            peak.cues = peak.cues.max(held.cues);
            peak.voices = peak.voices.max(held.voices);
            peak.waves = peak.waves.max(held.waves);
        }
        println!("seed {seed:#x}: {started} cues started; peak {} cues, {} voices, {} waves", peak.cues, peak.voices, peak.waves);
        assert!(started > 1000 && peak.waves == 64, "seed {seed}: the run is too quiet: {started} started, {peak:?}");

        // Resume everything and stop everything, again and again for the cues a stop starts; every object leaves.
        eng.set_system_pause(false);
        eng.set_game_pause(false);
        eng.vo_cancel_all();
        let empty = Held { free_stream_nodes: usize::from(REGION_NODES), ..Held::default() };
        for round in 0..6000 {
            if round % 40 == 0 {
                for h in with_children(eng, &mine) {
                    MusicCues::set_paused(eng, h, false);
                    eng.stop_sound(h);
                }
            }
            step(eng, &mut lcg, u64::MAX);
            eng.update_object_emitters(0.0, &mut lcg, |_| None);
            if eng.held() == empty {
                return;
            }
        }
        panic!("seed {seed:#x}: left after every cue was stopped: {:?}", eng.held());
    }

    #[test]
    fn thousands_of_random_calls_leave_nothing() {
        let (mut eng, guids) = shipped();
        let kinds = kinds(&eng, &guids);
        for (name, list) in &kinds {
            println!("{name}: {} cues", list.len());
            assert!(!list.is_empty(), "no {name} cue in the shipped banks");
        }
        for seed in [0x1234_5678_9ABC, 0x000B_AD5E_ED77, 0x7777_1111_2222] {
            run(&mut eng, &kinds, seed, 4000);
        }
    }
}

// ---- the emitters of positional cues ---------------------------------------------------------------

/// The emitters the mixer holds, of those with a key under `keys`.
fn emitters(eng: &AudioEngine, keys: u32) -> usize {
    (0..keys).filter(|&k| eng.mixer.has_emitter(k)).count()
}

/// A cue's emitter leaves the mixer with the cue: stopped, played out, on an object, or flushed.
#[test]
fn no_emitter_is_left_when_the_positional_cues_end() {
    let mut eng = engine();
    let at = Some(Vec3::new(3.0, 0.0, 0.0));
    for _ in 0..50 {
        let h = cue(&mut eng, "placed", at);
        frames(&mut eng, 3);
        eng.stop_sound(h);
        frames(&mut eng, 15);
    }
    assert_eq!(emitters(&eng, 1000), 0, "after stops");

    cue(&mut eng, "placed", at);
    frames(&mut eng, 150);
    assert_eq!(emitters(&eng, 1000), 0, "after a cue played out");

    let h = eng.cue_sound_on_object(7, at, m2("placed")).expect("starts");
    frames(&mut eng, 3);
    assert_eq!(emitters(&eng, 1000), 1, "the object's cue is placed");
    eng.stop_sound(h);
    frames(&mut eng, 15);
    eng.update_object_emitters(DT, &mut Lcg::game(), |_| at);
    frames(&mut eng, 1);
    assert_eq!(emitters(&eng, 1000), 0, "after the object's record went");

    cue(&mut eng, "placed", at);
    frames(&mut eng, 3);
    eng.stop_and_flush_all_sounds();
    // A flushed voice reaches its free slot, where its source goes, in three ticks.
    frames(&mut eng, 5);
    assert_eq!(emitters(&eng, 1000), 0, "after a flush");
}

/// A cue loop restarts a track whose child still runs, and the track starts a second child. When the first ends, the
/// parent is done and the second child plays on through the parent's emitter: a loop waiting there for a wave keeps the
/// emitter until it has ended.
#[test]
fn a_child_that_outlives_its_parent_keeps_the_emitter_it_waits_at() {
    let mut eng = engine();
    for _ in 0..64 {
        cue(&mut eng, "filler_loop", None);
    }
    frames(&mut eng, 3);
    let parent = cue(&mut eng, "looping_parent", Some(Vec3::new(3.0, 0.0, 0.0)));
    frames(&mut eng, 6);
    let first = *eng.cue_children(parent).first().expect("the first child");
    frames(&mut eng, 20);
    let second = *eng.cue_children(parent).first().expect("the second child");
    assert_ne!(first, second, "the loop started another child");
    eng.stop_sound(first);
    frames(&mut eng, 10);
    assert!(!eng.cue_is_playing(parent) && eng.cue_is_playing(second), "the second child outlives its parent");
    assert!(!heard(&eng, second), "it waits for a wave");
    let fillers: Vec<CueHandle> = (1..=64).map(CueHandle).collect();
    for &f in &fillers {
        eng.stop_sound(f);
    }
    frames(&mut eng, 30);
    assert!(heard(&eng, second), "it got a wave");
    eng.stop_sound(second);
    frames(&mut eng, 30);
    assert_nothing_left(&eng, &[parent, first, second]);
    assert_eq!(emitters(&eng, 1000), 0);
}

// ---- when a wave's source is made ------------------------------------------------------------------

/// `0x00837830` opens the stream only once the wave is won, so a sound refused a wave reads nothing and does not hold
/// up the streams behind it.
#[test]
fn a_refused_streamed_sound_does_not_delay_the_streams_behind_it() {
    let first_moves = |refused: usize| {
        let mut eng = engine();
        for _ in 0..64 {
            cue(&mut eng, "filler_loop", None);
        }
        frames(&mut eng, 5);
        assert_eq!(eng.pool.waves_in_use(), 64);
        eng.set_game_dir(game_dir("refused"));
        stream_the_wave(&mut eng);
        for _ in 0..refused {
            cue(&mut eng, "quiet", None);
        }
        let line = cue(&mut eng, "speech", None);
        (1..=60).find(|_| {
            frames(&mut eng, 1);
            voice(&eng, line).and_then(|v| eng.mixer.position(v)).is_some_and(|p| p > 0.0)
        })
    };
    let alone = first_moves(0);
    assert!(alone.is_some(), "the voice line is never heard");
    for refused in [1, 4, 12, 24] {
        assert_eq!(first_moves(refused), alone, "{refused} refused sounds started with it");
    }
}

// ---- a looping sound whose wave cannot be made -----------------------------------------------------

/// An engine whose six-entry stream table is full, so the streamed wave of the bank cannot be opened.
fn full_table(test: &str) -> AudioEngine {
    let mut eng = engine();
    eng.set_game_dir(game_dir(test));
    for k in 0..6 {
        let name = format!("s{k}");
        eng.open_stream_file(&name, &name).expect("the table takes six files");
    }
    stream_the_wave(&mut eng);
    eng
}

/// The failed open leaves through `0x00837B36`, and `FUN_00836c70`, finding no wave (`0x0083706C`), writes state 0 for
/// loop byte `0xFF` (`0x00837759`): the next update makes the wave again.
#[test]
fn a_loop_whose_stream_does_not_open_is_tried_again() {
    let mut eng = full_table("retry");
    let h = cue(&mut eng, "quiet_loop", None);
    frames(&mut eng, 10);
    assert!(eng.cue_is_playing(h), "the loop ended");
    assert!(voice(&eng, h).is_some() && !heard(&eng, h), "it keeps its instance and holds no wave");
    assert!(eng.unplayed().iter().any(|u| u.cue == m2("quiet_loop") && u.reason.contains("stream table is full")));
    assert!(eng.close_stream_file("s0"), "a table entry is free again");
    frames(&mut eng, 10);
    assert!(heard(&eng, h));
    assert!(voice(&eng, h).and_then(|v| eng.mixer.position(v)).is_some_and(|p| p > 0.0), "the wave plays");
}

/// A stop writes state 2 on an instance without a wave (`0x00837DF9`), which is released before it updates again
/// (`0x0083BF11`), so a loop waiting to be tried again can be stopped.
#[test]
fn a_loop_being_tried_again_can_be_stopped() {
    let mut eng = full_table("stop");
    let h = cue(&mut eng, "quiet_loop", None);
    frames(&mut eng, 10);
    assert!(eng.cue_is_playing(h), "the loop ended");
    eng.stop_sound(h);
    frames(&mut eng, 10);
    assert_nothing_left(&eng, &[h]);
}

/// A wave whose bank is not resident leaves through `0x00837C30` with no wave, which a loop survives the same way: here
/// the bank is gone before the loop's sound fires.
#[test]
fn a_loop_whose_bank_is_gone_waits_for_it() {
    let mut eng = engine();
    let bank = eng.find_wavebank(m2(BANK)).expect("resident").clone();
    let h = cue(&mut eng, "late_loop", None);
    frames(&mut eng, 1);
    assert!(eng.unload_wavebank(m2(BANK)));
    frames(&mut eng, 20);
    assert!(eng.cue_is_playing(h), "the loop ended");
    assert!(!heard(&eng, h));
    eng.register_wavebank(bank);
    frames(&mut eng, 3);
    assert!(heard(&eng, h));
    let v = voice(&eng, h).expect("a voice");
    assert!(eng.mixer.position(v).is_some_and(|p| p > 0.0 && p < 0.2), "the clip from its start");
    eng.stop_sound(h);
    frames(&mut eng, 30);
    assert_nothing_left(&eng, &[h]);
}

// ---- a stop and then a pause -----------------------------------------------------------------------

/// `0x00835680` writes the pause bit and pauses the wave; it leaves the instance state the stop wrote (`+0x88`). So a
/// cue stopped and then paused inside its fade goes on fading at the resume.
#[test]
fn a_pause_inside_a_stop_fade_resumes_the_fade() {
    for pause_sound in [false, true] {
        let mut eng = engine();
        let h = cue(&mut eng, "quiet_loop", None);
        frames(&mut eng, 10);
        eng.stop_sound(h);
        frames(&mut eng, 1);
        if pause_sound {
            eng.pause_sound(h);
        } else {
            MusicCues::set_paused(&mut eng, h, true);
        }
        frames(&mut eng, 5);
        MusicCues::set_paused(&mut eng, h, false);
        frames(&mut eng, 90);
        assert_nothing_left(&eng, &[h]);
    }
}

/// The game's pause takes the object cues, one just stopped among them.
#[test]
fn the_game_pause_inside_a_stop_fade_leaves_nothing() {
    let mut eng = engine();
    let h = eng.cue_sound_on_object(7, Some(Vec3::ZERO), m2("quiet_loop")).expect("starts");
    frames(&mut eng, 10);
    eng.stop_object_cue(7, m2("quiet_loop"));
    frames(&mut eng, 1);
    eng.set_game_pause(true);
    frames(&mut eng, 30);
    eng.set_game_pause(false);
    frames(&mut eng, 90);
    assert_nothing_left(&eng, &[h]);
}

/// A cue paused, stopped and resumed after the fade's time ends, also when another sound has taken its voice slot since.
#[test]
fn a_cue_stopped_while_paused_ends_after_the_resume() {
    let mut eng = engine();
    let h = cue(&mut eng, "quiet_loop", None);
    frames(&mut eng, 10);
    MusicCues::set_paused(&mut eng, h, true);
    eng.stop_sound(h);
    frames(&mut eng, 30);
    let others: Vec<CueHandle> = (0..400).filter_map(|_| eng.cue_sound(m2("quiet"), None).ok()).collect();
    frames(&mut eng, 2);
    MusicCues::set_paused(&mut eng, h, false);
    frames(&mut eng, 5);
    assert!(!eng.cue_is_playing(h), "the stopped cue never ends");
    for o in others {
        eng.stop_sound(o);
    }
    frames(&mut eng, 30);
    assert_nothing_left(&eng, &[h]);
}

// ---- a sound whose wave cannot be made takes no wave from another one -----------------------------

/// `0x00837874` looks the clip up before anything else in `CreateWave`: a loop whose bank is gone when its sound fires
/// (`0x00837C30`) takes no wave by stealing one, so every quieter sound keeps its wave while it waits for the bank.
#[test]
fn a_loop_whose_bank_is_gone_steals_no_wave() {
    let mut eng = engine();
    let quiet: Vec<CueHandle> = (0..64).map(|_| cue(&mut eng, "quiet", None)).collect();
    frames(&mut eng, 5);
    assert_eq!(eng.pool.waves_in_use(), 64, "every wave is held");
    let louder = cue(&mut eng, "late_filler", None);
    frames(&mut eng, 1);
    assert!(eng.unload_wavebank(m2(BANK)));
    for update in 0..10 {
        frames(&mut eng, 1);
        assert!(quiet.iter().all(|&h| heard(&eng, h)), "update {update}: a quieter sound lost its wave");
    }
    assert!(voice(&eng, louder).is_some() && !heard(&eng, louder), "the loop fired, has its instance and waits for its bank");
}

/// The same for a one-shot: its bank goes while its start delay runs. It ends, and no quieter sound loses its wave.
#[test]
fn a_one_shot_whose_bank_goes_in_its_start_delay_steals_no_wave() {
    let mut eng = engine();
    let quiet: Vec<CueHandle> = (0..64).map(|_| cue(&mut eng, "quiet", None)).collect();
    frames(&mut eng, 5);
    assert_eq!(eng.pool.waves_in_use(), 64, "every wave is held");
    let speech = cue(&mut eng, "delayed_speech", None);
    frames(&mut eng, 1);
    let v = voice(&eng, speech).expect("the sound fired and took a voice");
    assert!(!eng.pool.holds_wave(v), "it waits out its start delay");
    assert!(eng.unload_wavebank(m2(BANK)));
    frames(&mut eng, 30);
    assert!(!eng.cue_is_playing(speech), "the one-shot ended");
    assert!(quiet.iter().all(|&h| heard(&eng, h)), "a quieter sound lost its wave");
}

/// `0x00837B36` gives a refused stream's wave back in the same update (`0x00837D50`), before the next instance is
/// looked at. A streamed sound due first, whose stream does not open, leaves its wave to the resident one-shot due after
/// it, which does not outrank the holders, so the one-shot plays in that update.
#[test]
fn a_wave_whose_stream_does_not_open_goes_to_the_next_sound() {
    let mut eng = engine();
    for _ in 0..63 {
        cue(&mut eng, "filler_loop", None);
    }
    frames(&mut eng, 5);
    assert_eq!(eng.pool.waves_in_use(), 63, "one wave is free");
    eng.set_game_dir(game_dir("next_sound"));
    for k in 0..6 {
        let name = format!("s{k}");
        eng.open_stream_file(&name, &name).expect("the table takes six files");
    }
    stream_the_wave(&mut eng);
    cue(&mut eng, "speech", None);
    let resident = cue(&mut eng, "resident_once", None);
    frames(&mut eng, 1);
    assert!(eng.unplayed().iter().any(|u| u.cue == m2("speech") && u.reason.contains("stream table is full")), "the streamed sound was refused its stream");
    assert!(heard(&eng, resident), "the resident one-shot got the wave in the same update");
    assert!(voice(&eng, resident).and_then(|v| eng.mixer.position(v)).is_some_and(|p| p > 0.0), "and plays");
}
