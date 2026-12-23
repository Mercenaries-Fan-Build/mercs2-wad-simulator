//! Faults of the engine's voices, through its public calls: a pause and a stop of one cue (`0x00835680`,
//! `0x00835720`), a sound whose wave cannot be made (`0x00837830`, `0x00836C70`), when a wave's source is made, and what
//! is left once every cue has ended.
//!
//! The bank is authored here. Its group priorities are the values the shipped soundbanks use.

use mercs2_audio::decks::MusicCues;
use mercs2_audio::encode::{build_general, CueBodySpec, CueDef, GroupFormSpec, GroupHeadParams, GroupSpec, MultiGroupParams, Pcm16, TablesSpec, WaveSpec};
use mercs2_audio::multitrack::{MultiTrackCue, Sound, SoundEntry, Track};
use mercs2_audio::sounddb::SoundDb;
use mercs2_audio::wave::{DecodedClip, StreamRange, Wavebank};
use mercs2_audio::{AudioEngine, CueHandle, MixerConfig, VoiceId};
use mercs2_core::glam::Vec3;
use mercs2_core::random::Lcg;
use mercs2_formats::hash::pandemic_hash_m2 as m2;

const BANK: &str = "fnv_e_voice_faults";
const DT: f32 = 1.0 / 30.0;

/// `(cue name, group priority, loops for ever, positional)`; every wave is 4 s long.
const CUES: [(&str, f32, bool, bool); 5] = [
    ("quiet", 0.3, false, false),
    ("quiet_loop", 0.3, true, false),
    ("filler_loop", 0.95, true, false),
    ("speech", 0.98, false, false),
    ("placed", 0.5, false, true),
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

/// An engine holding the bank: the cues of [`CUES`], and `late_loop`, which plays `quiet_loop`'s sound 0.2 s after it
/// starts.
fn engine() -> AudioEngine {
    let groups = CUES.iter().map(|&(_, priority, looping, positional)| group(priority, looping, positional)).collect();
    let def = |name: &str, body| CueDef { name: name.into(), guid: m2(name), byte_06: 0, gain: 1.0, body };
    let mut cues: Vec<CueDef> = CUES.iter().enumerate().map(|(i, c)| def(c.0, body(i, 0.0))).collect();
    cues.push(def("late_loop", body(1, 0.2)));
    let spec = TablesSpec {
        name: BANK.into(),
        hash: m2(BANK),
        waves: vec![WaveSpec { clip_hash: 1, pcm: Pcm16 { channels: 1, sample_rate: 22050, samples: vec![1000; 22050 * 4] } }],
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

/// Replace the bank's wave by one streamed from `speech`, for every wave made from now on.
fn stream_the_wave(eng: &mut AudioEngine) {
    let range = StreamRange { offset: 0, size: (BLOCKS * 36) as u32, length: (BLOCKS * 128) as u32 };
    let clip = DecodedClip { clip_hash: 1, channels: 1, sample_rate: 22050, samples: Vec::new(), stream: Some(range) };
    eng.register_wavebank(Wavebank { self_hash: m2(BANK), stream_name: Some("speech".into()), clips: vec![clip] });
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

/// A wave whose bank is not resident leaves through `0x00837C30` with no wave, which a loop survives the same way: the
/// bank gone before the loop's sound fires, and gone under a loop that waits for a wave.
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
