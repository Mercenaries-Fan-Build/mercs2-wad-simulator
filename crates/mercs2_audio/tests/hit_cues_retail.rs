//! The cues a bullet hit's material key table gives are cue guids of the shipped sound databases, and each plays audible samples.
//!
//! The cells of the material key table (`materialparam` type 3, read by reader 5 of the hit ring, `0x5FCE10`) and the sound word of
//! the decal matrices name cues that no `Sounds` row holds (HANDOVER_READS_7I section 1.3). Here every one of them is looked up in the
//! sound databases of `vz.wad`, started positional with the soundbanks and wavebanks resident, and mixed.
//!
//! Game-gated, built by the `retail` feature: reads the `vz.wad` named by the repo-root `.mercs2-local.toml`, and fails if it is absent.

use std::fs::File;

use mercs2_audio::soundbank::Soundbank;
use mercs2_audio::sounddb::SoundDb;
use mercs2_audio::AudioEngine;
use mercs2_formats::ffcs::load_ffcs_archive;
use mercs2_formats::game_paths::local_config_vz_wad;
use mercs2_formats::sges::decompress_block;
use mercs2_formats::types::{TYPE_HASH_SOUNDBANK, TYPE_HASH_WAVEBANK, TYPE_ID_SOUNDBANK, TYPE_ID_WAVEBANK};
use mercs2_formats::ucfx::{extract_data_chunk, walk_decompressed_block};
use mercs2_core::glam::Vec3;

const TYPE_HASH_SOUNDDB: u32 = mercs2_audio::sounddb::ASSET_TYPE_SOUNDDB;
const TYPE_ID_SOUNDDB: u32 = 13;

/// The cues of the material key table a rifle round meets (HANDOVER_READS_7I section 1.3, the port's reader 5 log lines): generic
/// (soldier, grass), stone (wall), metal (car, dumpster), tree, metal building, wood, glass, brick, the glass sound word of matrix B.
const HIT_CUES: [(u32, &str); 9] = [
    (0x19A5_E410, "generic: a soldier, grass"),
    (0x7BE2_0CC1, "stone: a wall"),
    (0x3A72_535B, "metal: a car, a dumpster"),
    (0x24CF_6DB4, "tree"),
    (0xBFB5_498B, "metal building"),
    (0x2E77_CE12, "wood building"),
    (0x75DF_22EC, "glass building"),
    (0x8795_15D2, "brick building"),
    (0xDE41_4CD6, "glass sound word of decal matrix B"),
];

#[test]
fn every_hit_cue_is_a_shipped_cue_and_mixes_audible_samples() {
    let path = local_config_vz_wad(std::path::Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
    let mut f = File::open(&path).unwrap_or_else(|e| panic!("open {}: {e}", path.display()));
    let size = f.metadata().expect("wad metadata").len();
    let arch = load_ffcs_archive(&mut f, size).expect("FFCS archive");
    let mut blocks: Vec<u16> = arch
        .aset
        .iter()
        .filter(|a| [TYPE_ID_WAVEBANK, TYPE_ID_SOUNDBANK, TYPE_ID_SOUNDDB].contains(&a.type_id))
        .map(|a| a.block_index())
        .collect();
    blocks.sort_unstable();
    blocks.dedup();
    let mut eng = AudioEngine::default();
    eng.set_rng_seed(5);
    let (mut soundbanks, mut sounddbs, mut wavebanks) = (Vec::new(), Vec::new(), 0);
    for b in blocks {
        let dec = decompress_block(&mut f, &arch.indx, b).unwrap_or_else(|e| panic!("block {b}: {e}"));
        let (parsed, _) = walk_decompressed_block(&dec, "hit_cues_retail");
        for (i, e) in parsed.entries.iter().enumerate() {
            let body = extract_data_chunk(&parsed.containers[i]);
            match (e.type_hash, body) {
                (TYPE_HASH_WAVEBANK, Some(body)) => {
                    eng.load_wavebank(&body).expect("wavebank loads");
                    wavebanks += 1;
                }
                (TYPE_HASH_SOUNDBANK, Some(body)) => {
                    eng.load_soundbank(&body).expect("soundbank loads");
                    soundbanks.push(Soundbank::parse(&body).expect("soundbank").bank_hash);
                }
                (TYPE_HASH_SOUNDDB, Some(body)) => sounddbs.push(SoundDb::parse(&body).expect("sounddb")),
                _ => {}
            }
        }
    }
    let mut catalog = SoundDb::default();
    for db in &sounddbs {
        catalog.merge(db);
    }
    eng.set_sounddb(catalog);
    println!("hit cues: {wavebanks} wavebanks, {} soundbanks, {} sounddbs resident", soundbanks.len(), sounddbs.len());
    for (cue, what) in HIT_CUES {
        // A cue can pick no sound on a start (a play chance), so each is started 10 times and counted.
        let (mut audible, mut peak, mut first_waves) = (0, 0.0f32, None);
        for _ in 0..10 {
            eng.stop_and_flush_all_sounds();
            eng.pool = mercs2_audio::VoicePool::new(64);
            // The list entry's first float, 1.0, is given to each cue-local parameter (INFERRED: the translator's start value).
            let params: Vec<(u32, f32)> = eng.cue_param_hashes(cue).into_iter().map(|p| (p, 1.0)).collect();
            let h = eng.cue_sound_with_params(cue, Some(Vec3::new(2.0, 0.0, 3.0)), &params).unwrap_or_else(|e| panic!("hit cue 0x{cue:08X} ({what}) refused: {e:?}"));
            let waves = eng.cue_waves(h);
            assert!(!waves.is_empty(), "hit cue 0x{cue:08X} ({what}) names waves");
            first_waves.get_or_insert((waves.len(), waves[0]));
            let mut this = 0.0f32;
            for _ in 0..120 {
                eng.tick(1.0 / 60.0);
                this = this.max(mercs2_audio::mixer::rms_i16(&eng.render(735)));
            }
            audible += usize::from(this > 0.0);
            peak = peak.max(this);
        }
        let (n, first) = first_waves.expect("a start");
        println!("hit cue 0x{cue:08X} ({what}): {} local parameter(s), {n} waves, first (bank, index, clip) {first:08X?}, audible in {audible} of 10 starts, mix rms peak {peak:.1}", eng.cue_param_hashes(cue).len());
        assert!(audible > 0, "hit cue 0x{cue:08X} ({what}) mixes silence in all 10 starts");
    }
}
