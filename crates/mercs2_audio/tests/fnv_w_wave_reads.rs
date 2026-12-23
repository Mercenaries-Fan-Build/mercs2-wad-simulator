//! The wave reads against the shipped streams: `music.pws`, `ambience.pws` and `vo_stream.english.pws`
//! played through the port's stream table, mixer and voice pool, one sound update per frame (30 frames a
//! second unless a test says otherwise), with the clips the shipped wavebanks name.
//!
//! Game-gated (the `retail` feature): the install is the one the repo-root `.mercs2-local.toml` or
//! `MERCS2_GAME_DIR` names.

#![cfg(feature = "retail")]

use std::fs::File;

use mercs2_audio::stream::{StreamStats, StreamTable, StreamedPcm, AUDIO_DIR, REGION_NODES};
use mercs2_audio::wave::{DecodedClip, Wavebank};
use mercs2_audio::{Mixer, MixerConfig, PcmSource, VoiceId, VoicePool, VoiceRequest};
use mercs2_formats::ffcs::load_ffcs_archive;
use mercs2_formats::game_paths::local_config_vz_wad;
use mercs2_formats::hash::pandemic_hash_m2 as m2;
use mercs2_formats::sges::decompress_block;
use mercs2_formats::types::{TYPE_HASH_WAVEBANK, TYPE_ID_WAVEBANK};
use mercs2_formats::ucfx::{extract_data_chunk, walk_decompressed_block};

const RATE: u32 = 44_100;
const FPS: u32 = 30;

fn vz_wad() -> std::path::PathBuf {
    local_config_vz_wad(std::path::Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"))
}

/// The streamed wavebank named `name` in the archive at `path`.
fn bank(path: &std::path::Path, name: &str) -> Wavebank {
    let mut f = File::open(path).unwrap_or_else(|e| panic!("open {}: {e}", path.display()));
    let size = f.metadata().expect("wad metadata").len();
    let arch = load_ffcs_archive(&mut f, size).expect("FFCS archive");
    let mut blocks: Vec<u16> = arch.aset.iter().filter(|a| a.type_id == TYPE_ID_WAVEBANK).map(|a| a.block_index()).collect();
    blocks.sort_unstable();
    blocks.dedup();
    for b in blocks {
        let dec = decompress_block(&mut f, &arch.indx, b).unwrap_or_else(|e| panic!("block {b}: {e}"));
        let (parsed, _) = walk_decompressed_block(&dec, "fnv_w_wave_reads");
        for (i, e) in parsed.entries.iter().enumerate() {
            if e.type_hash != TYPE_HASH_WAVEBANK {
                continue;
            }
            // A localized archive keys its entries by another name: the body carries the bank's own.
            let body = extract_data_chunk(&parsed.containers[i]).expect("a data chunk");
            let bank = Wavebank::parse(&body).unwrap_or_else(|e| panic!("{name}: {e}"));
            if bank.self_hash == m2(name) {
                return bank;
            }
        }
    }
    panic!("{} holds no wavebank {name}", path.display())
}

/// A bank's streamed clips, the longest first.
fn longest(bank: &Wavebank) -> Vec<DecodedClip> {
    let mut clips: Vec<DecodedClip> = bank.clips.iter().filter(|c| c.is_streamed()).cloned().collect();
    clips.sort_by_key(|c| std::cmp::Reverse(c.stream.expect("streamed").size));
    clips
}

/// What one voice did.
#[derive(Clone, Debug, Default)]
struct Heard {
    /// Updates from its start to the first that moved its position.
    start: Option<u32>,
    /// Updates, once started, that did not move it.
    stood: u32,
    /// The update whose mix finished it.
    ended: Option<u32>,
}

struct Voice {
    id: VoiceId,
    born: u32,
    at: f32,
    heard: Heard,
}

struct Rig {
    table: StreamTable,
    mixer: Mixer,
    pool: VoicePool,
    voices: Vec<Voice>,
    update: u32,
}

impl Rig {
    fn new() -> Rig {
        let mut table = StreamTable::default();
        table.set_game_dir(vz_wad().parent().and_then(std::path::Path::parent).expect("the install folder").to_path_buf());
        for (file, alias) in [("vo_stream.english.pws", "vo_stream.pws"), ("music.pws", "music.pws"), ("ambience.pws", "ambience.pws")] {
            table.open(&format!("{AUDIO_DIR}\\{file}"), alias).unwrap_or_else(|e| panic!("{e}"));
        }
        let mixer = Mixer::new(MixerConfig { sample_rate: RATE, channels: 2 });
        Rig { table, mixer, pool: VoicePool::new(64), voices: Vec::new(), update: 0 }
    }

    /// Start `clip` of the bank whose stream is `pws`; returns the voice's index.
    fn play(&mut self, pws: &str, clip: &DecodedClip, loops: u32) -> usize {
        let range = clip.stream.expect("a streamed clip");
        let file = self.table.wave_open(pws).unwrap_or_else(|e| panic!("{e}")).expect("the table has room");
        let channels = usize::from(clip.channels);
        let pcm = StreamedPcm::new(&self.table, file, u64::from(range.offset), u64::from(range.size), channels, u64::from(range.length))
            .expect("whole blocks");
        let id = self.pool.acquire(&VoiceRequest { priority: 200, ..VoiceRequest::default() }).expect("a voice is free");
        self.mixer.attach_pcm(id, PcmSource::streamed(pcm, channels, clip.sample_rate, RATE).with_loops(loops));
        self.voices.push(Voice { id, born: self.update, at: 0.0, heard: Heard::default() });
        self.voices.len() - 1
    }

    /// One frame as the engine runs it: the stream work, the pool's step, the mix.
    fn step(&mut self) {
        self.frame(1.0 / FPS as f32);
    }

    /// A frame of `dt` seconds: one sound update, and a mix of the time that passed, capped at 250 ms as
    /// `AudioEngine::pump` caps it.
    fn frame(&mut self, dt: f32) {
        self.update += 1;
        self.table.worker().lock().expect("the worker's lock").run();
        self.pool.tick(dt);
        let mut out = vec![0i16; (RATE as f32 * dt.min(0.25)).round() as usize * 2];
        self.mixer.mix(&mut self.pool, &mut out, |_| 1.0);
        for v in &mut self.voices {
            // Voice ids are reused: a voice that ended is not looked at again.
            if v.heard.ended.is_some() {
                continue;
            }
            let Some(at) = self.mixer.position(v.id) else {
                v.heard.ended = Some(self.update - v.born);
                continue;
            };
            if at != v.at {
                v.heard.start.get_or_insert(self.update - v.born);
            } else if v.heard.start.is_some() {
                v.heard.stood += 1;
            }
            v.at = at;
        }
    }

    fn stats(&self) -> StreamStats {
        self.table.worker().lock().expect("the worker's lock").stats()
    }

    fn free_nodes(&self) -> usize {
        self.table.worker().lock().expect("the worker's lock").free_nodes()
    }

    fn report(&self, label: &str) {
        let starts: Vec<String> = self.voices.iter().map(|v| format!("{:?}/{}", v.heard.start, v.heard.stood)).collect();
        println!("{label}: {:?}, free nodes {}, start/stood per voice {}", self.stats(), self.free_nodes(), starts.join(" "));
    }
}

/// A music stream played twice through: it starts some updates late and never stops for a read.
#[test]
fn one_music_stream_plays_without_a_gap() {
    let music = longest(&bank(&vz_wad(), "music"));
    let clip = &music[0];
    let mut rig = Rig::new();
    rig.play("music.pws", clip, 1);
    let seconds = clip.stream.unwrap().length as f32 / 2.0 / f32::from(clip.channels) / clip.sample_rate as f32;
    for _ in 0..(seconds * 2.0 * FPS as f32) as u32 + 60 {
        rig.step();
    }
    rig.report(&format!("music {seconds} s, {} channels, {} Hz", clip.channels, clip.sample_rate));
    let heard = &rig.voices[0].heard;
    assert_eq!((heard.stood, rig.stats().missed, rig.stats().refused), (0, 0, 0));
    assert!(heard.start.expect("it starts") <= 4, "{heard:?}");
    assert!(heard.ended.expect("two plays end") >= (seconds * 2.0 * FPS as f32) as u32, "{heard:?}");
    assert_eq!(rig.free_nodes(), usize::from(REGION_NODES));
}

/// Two music decks, four ambience loops and a voice line, all started together, then a voice line every
/// second: more streams than the mid-mission capture holds (8 of 25 nodes).
#[test]
fn music_voice_lines_and_effects_together_play_without_a_gap() {
    let music = longest(&bank(&vz_wad(), "music"));
    let ambience = longest(&bank(&vz_wad(), "ambience"));
    let data = vz_wad();
    let vo = longest(&bank(&data.parent().expect("data folder").join("English.wad"), "vo_stream"));
    let mut rig = Rig::new();
    let mut loops = Vec::new();
    for clip in &music[..2] {
        loops.push(rig.play("music.pws", clip, 255));
    }
    for clip in &ambience[..4] {
        loops.push(rig.play("ambience.pws", clip, 255));
    }
    let mut lines = vec![rig.play("vo_stream.pws", &vo[0], 0)];
    let mut fewest = usize::MAX;
    for update in 0..60 * FPS {
        if update % FPS == FPS - 1 && update < 40 * FPS {
            // Short lines: the median of the bank by size.
            lines.push(rig.play("vo_stream.pws", &vo[vo.len() / 2 + update as usize / FPS as usize], 0));
        }
        rig.step();
        fewest = fewest.min(rig.free_nodes());
    }
    rig.report(&format!("mixed scene, fewest free nodes {fewest}"));
    assert_eq!((rig.stats().missed, rig.stats().refused, rig.stats().failed), (0, 0, 0));
    for (i, v) in rig.voices.iter().enumerate() {
        assert_eq!(v.heard.stood, 0, "voice {i}: {:?}", v.heard);
        // Seven waves asking for two buffers each: the last first buffer is the thirteenth read.
        assert!(v.heard.start.unwrap_or_else(|| panic!("voice {i} starts")) <= 16, "voice {i}: {:?}", v.heard);
    }
    assert!(loops.iter().all(|&i| rig.voices[i].heard.ended.is_none()));
    // The first is the bank's longest line and may outlast the minute; the short ones have ended.
    assert!(lines[1..20].iter().all(|&i| rig.voices[i].heard.ended.is_some()), "the short lines end");
}

/// Four stereo music streams, looping, for a minute of low and uneven frame rates. One read finishes per
/// frame and a 48 kHz stereo buffer lasts 1.21 s, so four streams are fed at 4 frames a second, where the mix's
/// 250 ms cap still keeps up with the clock; no mix finds an unread block at any of these rates.
#[test]
fn low_and_uneven_frame_rates_play_without_a_gap() {
    let music = longest(&bank(&vz_wad(), "music"));
    let patterns: [&[f32]; 4] = [&[0.1], &[0.25], &[0.008, 0.008, 0.008, 0.2], &[1.0 / 30.0, 1.0 / 30.0, 3.0]];
    for frames in patterns {
        let mut rig = Rig::new();
        for i in 0..4 {
            rig.play("music.pws", &music[i % 2], 255);
        }
        let mut passed = 0.0;
        for &dt in frames.iter().cycle() {
            rig.frame(dt);
            passed += dt;
            if passed >= 60.0 {
                break;
            }
        }
        rig.report(&format!("four streams, frames of {frames:?} s"));
        assert_eq!((rig.stats().missed, rig.stats().refused, rig.stats().failed), (0, 0, 0), "{frames:?}");
        for (i, v) in rig.voices.iter().enumerate() {
            assert!(v.heard.start.is_some() && v.heard.ended.is_none(), "{frames:?} voice {i}: {:?}", v.heard);
            assert_eq!(v.heard.stood, 0, "{frames:?} voice {i}: {:?}", v.heard);
        }
        // More than one buffer each was crossed: a read for every 1.21 s of each stream.
        assert!(rig.stats().read > 4 * 4, "{frames:?}: {:?}", rig.stats());
    }
}

/// Thirty looping streams at once against 25 nodes: the first twelve get both buffers, the thirteenth
/// only its first, the rest are refused their first and stay silent. The thirteenth asks again at every
/// update and is cut off when its first buffer runs out, unless a node comes free first.
#[test]
fn more_streams_than_nodes_fail_the_late_ones() {
    let music = longest(&bank(&vz_wad(), "music"));
    let mut rig = Rig::new();
    for _ in 0..30 {
        rig.play("music.pws", &music[0], 255);
    }
    for _ in 0..90 * FPS {
        rig.step();
    }
    let ended: Vec<Option<u32>> = rig.voices.iter().map(|v| v.heard.ended).collect();
    println!("thirty streams ended at: {ended:?}");
    rig.report("thirty streams");
    for (i, v) in rig.voices.iter().enumerate() {
        match i {
            0..=11 => assert!(v.heard.start.is_some() && v.heard.ended.is_none() && v.heard.stood == 0, "voice {i}: {:?}", v.heard),
            13.. => assert!(v.heard.start.is_none() && v.heard.ended.is_some(), "voice {i}: {:?}", v.heard),
            _ => assert!(v.heard.start.is_some() && v.heard.ended.is_some(), "voice {i}: {:?}", v.heard),
        }
    }
}

/// The engine's own path (`AudioEngine::cue_sound`, `tick`, `render`): the boot's streamed voice line and
/// looping music and ambience cues of `vz.wad`, at 30 frames a second. Each voice's position starts at a
/// printed update and then advances at every one while the cue holds it.
#[test]
fn engine_cues_start_and_do_not_stall() {
    use mercs2_audio::sounddb::{SoundDb, ASSET_TYPE_SOUNDDB};
    use mercs2_audio::AudioEngine;
    use mercs2_formats::types::{TYPE_HASH_SOUNDBANK, TYPE_ID_SOUNDBANK};

    let vz = vz_wad();
    let english = vz.parent().expect("data folder").join("English.wad");
    let mut eng = AudioEngine::default();
    eng.set_rng_seed(0x5EED_0002);
    let mut catalog = SoundDb::default();
    for path in [&vz, &english] {
        let mut f = File::open(path).unwrap_or_else(|e| panic!("open {}: {e}", path.display()));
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
            let (parsed, _) = walk_decompressed_block(&dec, "fnv_w_wave_reads");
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
    eng.set_sounddb(catalog);
    eng.set_game_dir(vz.parent().and_then(std::path::Path::parent).expect("the install folder").to_path_buf());
    for (file, alias) in [("vo_stream.english.pws", "vo_stream.pws"), ("music.pws", "music.pws"), ("ambience.pws", "ambience.pws")] {
        eng.open_stream_file(&format!("{AUDIO_DIR}\\{file}"), alias).unwrap_or_else(|e| panic!("{e}"));
    }

    // Alone, one after the other: a resident cue (which reads nothing, as a streamed one did before) and the
    // streamed line. Then the line with five looping cues that reach a streamed wave (retail_banks' list).
    let line = m2("Fiona-In-Mission-Contract-Vz01-146");
    let resident = run_cues(&mut eng, &[m2("ui_PDA_Open_01_st")]);
    let alone = run_cues(&mut eng, &[line]);
    let together = run_cues(&mut eng, &[line, 0x018F_6E62, 0x01CF_3FE8, 0x03D4_6092, 0x03EF_5376, 0x068F_45C6]);

    // Each looping cue alone too: an unread block is silent while the clock moves, which only the output shows,
    // and only one cue's output at a time can be read.
    for &c in &[line, 0x018F_6E62, 0x01CF_3FE8, 0x03D4_6092, 0x03EF_5376, 0x068F_45C6] {
        let h = run_cues(&mut eng, &[c]).remove(0);
        println!("engine cue 0x{c:08X} alone: {} silent updates of {}: {:?}", h.silent.len(), h.sounding, h.silent);
        assert_eq!(h.start, Some(3), "cue 0x{c:08X}");
        assert!(h.sounding > 2 * FPS, "cue 0x{c:08X} crosses several buffers: {}", h.sounding);
        assert_eq!(h.silent, Vec::<u32>::new(), "cue 0x{c:08X}");
    }

    let starts = |h: &[CueHeard]| h.iter().map(|h| h.start.expect("every cue starts")).collect::<Vec<_>>();
    assert_eq!(starts(&resident), [1], "a resident wave, made in the cue's first update (0x00836FC4)");
    assert_eq!(starts(&alone), [3], "one stream alone: two updates later");
    assert_eq!(starts(&together), [3, 5, 7, 9, 11, 13], "each stream behind another: two more");
    for h in alone.iter().chain(&together) {
        assert!(h.stood.iter().all(|&u| Some(u + 1) == h.ended), "stands only as it ends: {h:?}");
    }
}

/// What the engine's path did with one cue: the update its position first moved, the updates it did not move
/// afterwards, and the update its voice was gone.
#[derive(Clone, Debug, Default)]
struct CueHeard {
    start: Option<u32>,
    stood: Vec<u32>,
    ended: Option<u32>,
    /// Updates that moved its position (one that stands, as it ends, is in `stood`).
    sounding: u32,
    /// Those of them whose whole output was zero (the output of every cue playing, so it says something of
    /// this one only when it plays alone).
    silent: Vec<u32>,
}

/// Start `cues` together, run twenty seconds of updates, then stop them all.
fn run_cues(eng: &mut mercs2_audio::AudioEngine, cues: &[u32]) -> Vec<CueHeard> {
    use mercs2_audio::decks::MusicCues;
    let handles: Vec<_> = cues
        .iter()
        .map(|&c| eng.cue_sound(c, None).unwrap_or_else(|e| panic!("cue 0x{c:08X}: {e}")))
        .collect();
    let mut heard = vec![CueHeard::default(); handles.len()];
    let mut at = vec![0.0f32; handles.len()];
    for update in 1..=20 * FPS {
        eng.tick(1.0 / FPS as f32);
        let silent = eng.render((RATE / FPS) as usize).iter().all(|&s| s == 0);
        for (i, &h) in handles.iter().enumerate() {
            if eng.cue_voices(h).is_empty() {
                heard[i].ended.get_or_insert(update);
                continue;
            }
            let now = eng.position(h);
            if now != at[i] {
                heard[i].start.get_or_insert(update);
                heard[i].sounding += 1;
                if silent {
                    heard[i].silent.push(update);
                }
            } else if heard[i].start.is_some() {
                heard[i].stood.push(update);
            }
            at[i] = now;
        }
    }
    for (c, h) in cues.iter().zip(&heard) {
        println!("engine cue 0x{c:08X}: {h:?}");
    }
    for &h in &handles {
        eng.stop_sound(h);
    }
    for _ in 0..FPS {
        eng.tick(1.0 / FPS as f32);
        eng.render((RATE / FPS) as usize);
    }
    heard
}

/// Streams started and stopped over and over give every node back.
#[test]
fn stopped_streams_give_their_nodes_back() {
    let music = longest(&bank(&vz_wad(), "music"));
    let mut rig = Rig::new();
    for round in 0..50u32 {
        let id = {
            let i = rig.play("music.pws", &music[round as usize % 3], 255);
            rig.voices[i].id
        };
        for _ in 0..round % 7 {
            rig.step();
        }
        rig.pool.stop(id, false);
        for _ in 0..4 {
            rig.step();
        }
    }
    for _ in 0..60 {
        rig.step();
    }
    rig.report("churn");
    assert_eq!(rig.free_nodes(), usize::from(REGION_NODES));
    assert_eq!((rig.stats().refused, rig.stats().missed), (0, 0));
}
