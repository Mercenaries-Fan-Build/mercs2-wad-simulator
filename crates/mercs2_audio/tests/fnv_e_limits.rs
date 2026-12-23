//! The engine's side of the exe's three limits, through its public calls: which sound holds a wave when all 64 are
//! taken (`0x00837830`, `0x0082F990`, `0x00837C50`), what a sound without one does (`0x00836C70`), and the 96 cue
//! instances (`0x0082E960`).
//!
//! The bank is authored here. Its group priorities are the values the shipped soundbanks use (0.3, 0.5, 0.98, 1.0).

use mercs2_audio::decks::MusicCues;
use mercs2_audio::encode::{build_general, CueBodySpec, CueDef, GroupFormSpec, GroupHeadParams, GroupSpec, MultiGroupParams, Pcm16, TablesSpec, WaveSpec};
use mercs2_audio::multitrack::{Automation, MultiTrackCue, Sound, SoundEntry, Track};
use mercs2_audio::sounddb::SoundDb;
use mercs2_audio::wave::{DecodedClip, StreamRange, Wavebank};
use mercs2_audio::{AudioEngine, CueError, CueHandle, Listener, MixerConfig, VoiceId, VoicePool};
use mercs2_core::glam::Vec3;
use mercs2_formats::hash::pandemic_hash_m2 as m2;

const BANK: &str = "fnv_e_limits";
const DT: f32 = 1.0 / 30.0;

/// `(cue name, group priority, loops for ever, positional, wave)`; wave 0 is 4 s long, wave 1 is 0.1 s.
const CUES: [(&str, f32, bool, bool, usize); 8] = [
    ("quiet", 0.3, false, false, 0),
    ("loud", 1.0, false, false, 0),
    ("loud_short", 1.0, false, false, 1),
    ("quiet_loop", 0.3, true, false, 0),
    ("speech", 0.98, false, false, 0),
    ("placed", 0.5, false, true, 0),
    ("placed_loop", 0.5, true, true, 0),
    ("loud_loop", 1.0, true, false, 0),
];

fn group(priority: f32, looping: bool, positional: bool, wave: usize) -> GroupSpec {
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
        GroupFormSpec::Multi { params, waves: vec![(wave, 1.0)] }
    } else {
        GroupFormSpec::Single { wave, gain: 1.0, unknown_30: 0.0, weight: 1.0 }
    };
    GroupSpec { sound_id: 1, category: "sfx".into(), head, form }
}

/// A one-track cue playing group `index`; `child` is the cue its track starts once that sound is done.
fn body(index: usize, child: Option<u32>) -> CueBodySpec {
    let sound = Sound {
        slot: 0,
        byte_01: 2,
        byte_02: 2,
        selection: 1,
        start_s: 0.0,
        entries: vec![SoundEntry { soundbank: m2(BANK), group_index: index as u16, unknown_06: 0, weight: 1.0 }],
    };
    let automation = child.map(|cue| Automation::Kind7 { start_bits: 0, cue }).into_iter().collect();
    CueBodySpec::MultiTrack(MultiTrackCue {
        byte_10: 0,
        sound_slots: 1,
        unknown_18: 1.0,
        unknown_1c: -1.0,
        unknown_20: -1.0,
        unknown_24: 0.0,
        events: Vec::new(),
        curves: Vec::new(),
        tracks: vec![Track { byte_00: 0, unknown_04: -1.0, unknown_08: -1.0, automation, sounds: vec![sound] }],
        params: Vec::new(),
    })
}

/// An engine holding the bank: the cues of [`CUES`], and `parent`, which plays `loud_short`'s sound and then
/// starts the cue `quiet`.
fn engine() -> AudioEngine {
    let clip = |frames: usize| Pcm16 { channels: 1, sample_rate: 22050, samples: vec![1000; frames] };
    let groups = CUES.iter().map(|&(_, priority, looping, positional, wave)| group(priority, looping, positional, wave)).collect();
    let def = |name: &str, body| CueDef { name: name.into(), guid: m2(name), byte_06: 0, gain: 1.0, body };
    let mut cues: Vec<CueDef> = CUES.iter().enumerate().map(|(i, c)| def(c.0, body(i, None))).collect();
    cues.push(def("parent", body(2, Some(m2("quiet")))));
    let spec = TablesSpec {
        name: BANK.into(),
        hash: m2(BANK),
        waves: vec![WaveSpec { clip_hash: 1, pcm: clip(22050 * 4) }, WaveSpec { clip_hash: 2, pcm: clip(2205) }],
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

/// An engine with every wave held by a cue of `name`.
fn full_of(name: &str, position: Option<Vec3>) -> (AudioEngine, Vec<CueHandle>) {
    let mut eng = engine();
    let held: Vec<CueHandle> = (0..VoicePool::WAVE_CAPACITY).map(|_| cue(&mut eng, name, position)).collect();
    frames(&mut eng, 3);
    assert_eq!(eng.pool.waves_in_use(), VoicePool::WAVE_CAPACITY);
    assert!(held.iter().all(|&h| heard(&eng, h)));
    (eng, held)
}

#[test]
fn a_more_important_group_takes_a_wave_and_an_equal_one_does_not() {
    let (mut eng, held) = full_of("quiet", None);
    let equal = cue(&mut eng, "quiet", None);
    frames(&mut eng, 8);
    assert!(!eng.cue_is_playing(equal), "an equal priority is refused and over");
    assert!(held.iter().all(|&h| heard(&eng, h)));

    let speech = cue(&mut eng, "speech", None);
    frames(&mut eng, 2);
    assert!(heard(&eng, speech), "0.98 outranks 0.3");
    assert_eq!(held.iter().filter(|&&h| heard(&eng, h)).count(), VoicePool::WAVE_CAPACITY - 1);
}

#[test]
fn a_nearer_sound_of_the_same_group_takes_a_wave() {
    let (mut eng, held) = full_of("placed", Some(Vec3::new(90.0, 0.0, 0.0)));
    let near = cue(&mut eng, "placed", Some(Vec3::new(5.0, 0.0, 0.0)));
    frames(&mut eng, 2);
    assert!(heard(&eng, near), "0.5 x 1.0 outranks 0.5 x the far volume");
    assert_eq!(held.iter().filter(|&&h| heard(&eng, h)).count(), VoicePool::WAVE_CAPACITY - 1);
}

#[test]
fn a_refused_loop_waits_and_is_heard_when_a_wave_is_free() {
    let (mut eng, held) = full_of("loud", None);
    let waiting = cue(&mut eng, "quiet_loop", None);
    let other = cue(&mut eng, "quiet", None);
    frames(&mut eng, 8);
    assert!(!eng.cue_is_playing(other), "a sound that does not loop is over");
    assert!(eng.unplayed().iter().any(|u| u.cue == m2("quiet") && u.reason.contains("refused a wave")), "{:?}", eng.unplayed());
    assert!(eng.cue_is_playing(waiting) && !heard(&eng, waiting));
    let v = voice(&eng, waiting).expect("it keeps its instance");
    assert!(!eng.mixer.is_attached(v), "a sound with no wave has no source");

    eng.stop_sound(held[0]);
    frames(&mut eng, 12);
    assert!(heard(&eng, waiting));
    assert!(eng.mixer.is_attached(v));
}

#[test]
fn a_loop_that_gets_a_wave_back_starts_again() {
    let mut eng = engine();
    let looping = cue(&mut eng, "quiet_loop", None);
    frames(&mut eng, 30);
    let v = voice(&eng, looping).expect("a voice");
    assert!(eng.mixer.position(v).expect("a position") > 0.8);

    let held: Vec<CueHandle> = (0..VoicePool::WAVE_CAPACITY).map(|_| cue(&mut eng, "loud", None)).collect();
    frames(&mut eng, 3);
    assert!(!heard(&eng, looping) && eng.cue_is_playing(looping), "it gave its wave up and waits");
    assert!(!eng.mixer.is_attached(v), "the wave is gone");

    eng.stop_sound(held[0]);
    for _ in 0..30 {
        frames(&mut eng, 1);
        if heard(&eng, looping) {
            break;
        }
    }
    assert!(heard(&eng, looping));
    frames(&mut eng, 1);
    let position = eng.mixer.position(v).expect("a position");
    assert!(position < 0.1, "a new wave starts the clip: {position}");
}

#[test]
fn a_wave_out_of_range_is_given_back_and_made_again_in_range() {
    let mut eng = engine();
    let placed = cue(&mut eng, "placed_loop", Some(Vec3::new(5.0, 0.0, 0.0)));
    frames(&mut eng, 30);
    let v = voice(&eng, placed).expect("a voice");
    assert!(heard(&eng, placed));

    let at = |x: f32| Listener { active: true, position: Vec3::new(x, 0.0, 0.0), ..Listener::default() };
    eng.set_listener(0, at(500.0));
    frames(&mut eng, 3);
    assert_eq!(eng.pool.waves_in_use(), 0);
    assert!(eng.cue_is_playing(placed) && !eng.mixer.is_attached(v));

    eng.set_listener(0, at(0.0));
    frames(&mut eng, 2);
    assert!(heard(&eng, placed));
    let position = eng.mixer.position(v).expect("a position");
    assert!(position < 0.2, "a new wave starts the clip: {position}");
}

#[test]
fn a_paused_loop_takes_no_wave() {
    let (mut eng, held) = full_of("loud", None);
    let waiting = cue(&mut eng, "quiet_loop", None);
    frames(&mut eng, 3);
    MusicCues::set_paused(&mut eng, waiting, true);
    eng.stop_sound(held[0]);
    frames(&mut eng, 12);
    assert!(!heard(&eng, waiting), "a paused cue's sound takes no wave");
    MusicCues::set_paused(&mut eng, waiting, false);
    frames(&mut eng, 2);
    assert!(heard(&eng, waiting));
}

#[test]
fn a_stopped_sound_of_a_paused_cue_forgets_its_voice() {
    let mut eng = engine();
    let h = cue(&mut eng, "quiet_loop", None);
    frames(&mut eng, 3);
    MusicCues::set_paused(&mut eng, h, true);
    MusicCues::stop(&mut eng, h);
    frames(&mut eng, 30);
    assert!(eng.cue_instances(h).iter().all(|i| i.voice.is_none()), "{:?}", eng.cue_instances(h));
    assert_eq!(eng.pool.active_count(), 0);
}

// OPEN 0x00837741: a LOOPING sound whose wave cannot be made is tried again in the exe and ended by the port.
// Inputs: the cue `quiet_loop` (group loop byte 0xFF), its wave streamed from a file the full six-entry stream table
// cannot open; after two updates one table entry is freed; ten more updates run.
// Exe: the failed open leaves through 0x00837B36, 0x00837D50 clears instance +0x30 (0x00837D65), and FUN_00836c70,
// finding no wave (0x0083706C), writes state 0 for loop byte 0xFF (0x00837759), so the next update creates the wave
// and the sound plays.
// Port: the voice is over after the first failed open (`attach_wave`): the cue has no voice and is not playing.

/// A sound that does not loop keeps the state 2 `0x0083786A` wrote.
#[test]
fn a_sound_that_does_not_loop_ends_when_its_stream_does_not_open() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("fnv_e_limits");
    std::fs::create_dir_all(dir.join("Data")).expect("a game folder");
    let names = ["s0", "s1", "s2", "s3", "s4", "s5", "full"];
    for name in names {
        std::fs::write(dir.join("Data").join(name), [0u8; 72]).expect("a stream file");
    }
    let mut eng = engine();
    eng.set_game_dir(dir);
    for name in &names[..6] {
        eng.open_stream_file(name, name).expect("the table takes six files");
    }
    let range = StreamRange { offset: 0, size: 72, length: 256 };
    let clip = DecodedClip { clip_hash: 1, channels: 1, sample_rate: 22050, samples: Vec::new(), stream: Some(range) };
    eng.register_wavebank(Wavebank { self_hash: m2(BANK), stream_name: Some("full".into()), clips: vec![clip] });

    let h = cue(&mut eng, "quiet", None);
    frames(&mut eng, 2);
    assert!(eng.close_stream_file("s0"), "a table entry is free again");
    frames(&mut eng, 10);
    assert!(voice(&eng, h).is_none() && !eng.cue_is_playing(h), "the sound ended when its stream did not open");
    assert_eq!(eng.pool.active_count(), 0);
}

#[test]
fn the_cue_limit_refuses_the_next_cue() {
    let mut eng = engine();
    let held: Vec<CueHandle> = (0..96).map(|_| cue(&mut eng, "loud_loop", None)).collect();
    assert_eq!(eng.cue_sound(m2("loud"), None), Err(CueError::Outranked));
    assert_eq!(eng.cue_sound_on_object(7, None, m2("loud")), Err(CueError::Outranked));
    frames(&mut eng, 1);
    assert!(eng.object_cues(7).is_empty());
    assert!(held.iter().all(|&h| eng.cue_is_playing(h)), "nothing is stopped for the newcomer");

    eng.stop_sound(held[0]);
    frames(&mut eng, 30);
    assert!(eng.cue_sound(m2("loud"), None).is_ok(), "a finished cue gives its instance back");
}

/// Run until the cue is over; the updates it took, and whether it ever had a child.
fn until_over(eng: &mut AudioEngine, h: CueHandle) -> (usize, bool) {
    let mut child = false;
    for update in 1..100 {
        frames(eng, 1);
        child |= !eng.cue_children(h).is_empty();
        if !eng.cue_is_playing(h) {
            return (update, child);
        }
    }
    panic!("the cue never ends");
}

/// With no cue instance free `0x0082E960` calls no callback: the parent waits one update and is done.
#[test]
fn a_child_with_no_cue_instance_is_over_one_update_later() {
    let mut alone = engine();
    let plain = cue(&mut alone, "loud_short", None);
    let (sound_done, _) = until_over(&mut alone, plain);

    let mut eng = engine();
    for _ in 0..95 {
        cue(&mut eng, "quiet_loop", None);
    }
    let parent = cue(&mut eng, "parent", None);
    assert_eq!(until_over(&mut eng, parent), (sound_done + 1, false));
}

/// A cue the walk finds done gives its instance back before the cues after it update.
#[test]
fn a_cue_done_earlier_in_the_walk_leaves_room_for_a_child() {
    let mut eng = engine();
    for _ in 0..94 {
        cue(&mut eng, "quiet_loop", None);
    }
    cue(&mut eng, "loud_short", None);
    let parent = cue(&mut eng, "parent", None);
    assert!(until_over(&mut eng, parent).1, "the child starts");
}
