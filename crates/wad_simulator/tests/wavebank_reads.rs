//! The simulator reads every wavebank table of the shipped base archives through
//! `mercs2_audio::wave::WavebankFile`, and resolves a streamed bank's `.pws` the way the engine opens it
//! (`mrxsoundbanks.lua:80-107`, `0x02D70000` -> `0x035F0000` -> `FUN_00827340`).
//!
//! Game-gated, built by the `retail` feature: reads the `vz.wad` named by the repo-root
//! `.mercs2-local.toml` and the base archives and `Audios` directory beside it; a missing file fails the
//! test. Run with `cargo xtask retail-test`.

use std::fs::File;
use std::path::{Path, PathBuf};

use mercs2_audio::wave::{WaveData, WavebankFile};
use mercs2_formats::ffcs::load_ffcs_archive;
use mercs2_formats::sges::decompress_block;
use mercs2_formats::types::{TYPE_HASH_WAVEBANK, TYPE_ID_WAVEBANK};
use mercs2_formats::ucfx::{extract_data_chunk, walk_decompressed_block};
use wad_simulator::audio::wavebank::{consume_wavebank_with_options, LoadedWavebank, WavebankConsumeOptions};

/// The base archives that carry wavebanks, with the table count each holds.
const BASE_ARCHIVES: [(&str, usize); 7] = [
    ("vz.wad", 95),
    ("shell.wad", 3),
    ("English.wad", 43),
    ("French.wad", 43),
    ("German.wad", 43),
    ("Italian.wad", 43),
    ("Spanish.wad", 43),
];

fn data_dir() -> PathBuf {
    let vz = mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR")))
        .unwrap_or_else(|e| panic!("{e}"));
    vz.parent().expect("vz.wad has a directory").to_path_buf()
}

/// Every wavebank table of `wad`: its ASET name hash and its `data` chunk.
fn tables(wad: &Path) -> Vec<(u32, Vec<u8>)> {
    let mut f = File::open(wad).unwrap_or_else(|e| panic!("{}: {e}", wad.display()));
    let size = f.metadata().unwrap().len();
    let arch = load_ffcs_archive(&mut f, size).unwrap_or_else(|e| panic!("{}: {e}", wad.display()));
    let mut blocks: Vec<u16> =
        arch.aset.iter().filter(|a| a.type_id == TYPE_ID_WAVEBANK).map(|a| a.block_index()).collect();
    blocks.sort_unstable();
    blocks.dedup();
    let mut out = Vec::new();
    for b in blocks {
        let dec = decompress_block(&mut f, &arch.indx, b).unwrap_or_else(|e| panic!("{} block {b}: {e}", wad.display()));
        let (parsed, _) = walk_decompressed_block(&dec, "wavebank_reads");
        for (i, e) in parsed.entries.iter().enumerate() {
            if e.type_hash != TYPE_HASH_WAVEBANK {
                continue;
            }
            let body = extract_data_chunk(&parsed.containers[i]).expect("a wavebank container has a data chunk");
            out.push((e.name_hash, body.to_vec()));
        }
    }
    out
}

fn consume(asset: u32, body: &[u8], opts: WavebankConsumeOptions<'_>) -> LoadedWavebank {
    let slice = mercs2_formats::safe_slice::SafeSlice::new(body.to_vec(), "wavebank_reads");
    consume_wavebank_with_options(&slice, asset, opts).unwrap_or_else(|e| panic!("wavebank 0x{asset:08X}: {e}"))
}

#[test]
fn every_shipped_table_is_read_record_by_record_through_wavebankfile() {
    let dir = data_dir();
    let (mut tables_n, mut records_n, mut embedded_n, mut streamed_n) = (0, 0, 0, 0);
    for (name, expected) in BASE_ARCHIVES {
        let all = tables(&dir.join(name));
        assert_eq!(all.len(), expected, "{name}: wavebank tables");
        for (asset, body) in all {
            let file = WavebankFile::parse(&body).unwrap_or_else(|e| panic!("{name} 0x{asset:08X}: {e}"));
            let wb = consume(asset, &body, WavebankConsumeOptions::default());
            assert_eq!(wb.clips.len(), file.records.len(), "{name} 0x{asset:08X}: every record is read");
            assert_eq!(wb.self_hash, file.bank_hash);
            for (i, (c, r)) in wb.clips.iter().zip(&file.records).enumerate() {
                let at = format!("{name} 0x{asset:08X} record {i}");
                assert_eq!(
                    (c.clip_hash, c.channels, c.format, c.sample_rate, c.length),
                    (r.clip_hash, r.channels, r.format, r.sample_rate, r.length),
                    "{at}"
                );
                match &r.data {
                    WaveData::Embedded(blob) => {
                        assert_eq!((c.format, c.external_stream), (2, false), "{at}: PCM16 is format 2");
                        assert_eq!(c.data_size as usize, blob.len(), "{at}: size");
                        let start = c.data_offset as usize;
                        assert_eq!(&body[start..start + blob.len()], blob.as_slice(), "{at}: offset");
                        embedded_n += 1;
                    }
                    WaveData::Streamed { offset, size, .. } => {
                        assert_eq!((c.format, c.external_stream), (4, true), "{at}");
                        assert_eq!((c.data_offset, c.data_size), (*offset, *size), "{at}");
                        streamed_n += 1;
                    }
                }
            }
            tables_n += 1;
            records_n += file.records.len();
        }
    }
    eprintln!("tables {tables_n}, records {records_n} (embedded {embedded_n}, streamed {streamed_n})");
    assert_eq!(tables_n, 313);
}

/// What the three resolution modes say about every streamed bank of the base archives.
#[derive(Default, Debug, PartialEq, Eq)]
struct Tally {
    streamed_banks: usize,
    findings: usize,
    not_looked_for: usize,
    not_checked_no_language: usize,
    not_checked_other: usize,
}

fn tally(language: Option<&str>) -> Tally {
    let dir = data_dir();
    let audios = dir.join("Audios");
    let mut t = Tally::default();
    for (name, _) in BASE_ARCHIVES {
        for (asset, body) in tables(&dir.join(name)) {
            let wb = consume(asset, &body, WavebankConsumeOptions { audios_dir: Some(&audios), language, clip_pws_map: None });
            if wb.stream_name.is_none() {
                assert!(wb.stream_findings.is_empty() && wb.stream_notes.is_empty());
                continue;
            }
            t.streamed_banks += 1;
            for f in &wb.stream_findings {
                eprintln!("{name}: {f}");
            }
            t.findings += wb.stream_findings.len();
            for n in &wb.stream_notes {
                eprintln!("{name}: {n}");
                if n.contains("not looked for") {
                    t.not_looked_for += 1;
                } else if n.contains("no simulated language given") {
                    t.not_checked_no_language += 1;
                } else {
                    t.not_checked_other += 1;
                }
            }
        }
    }
    t
}

#[test]
fn the_simulated_language_resolves_its_streams_and_the_others_are_not_looked_for() {
    let t = tally(Some("english"));
    eprintln!("{t:?}");
    // music.pws (vz.wad, shell.wad), ambience.pws and English's vo_stream.english.pws are read and decoded in
    // full; French, German, Italian and Spanish name the other languages' banks.
    assert_eq!(t, Tally { streamed_banks: 8, findings: 0, not_looked_for: 4, not_checked_no_language: 0, not_checked_other: 0 });
}

#[test]
fn no_language_given_leaves_the_localized_streams_not_checked() {
    let t = tally(None);
    eprintln!("{t:?}");
    // The five `vo_stream` banks are not checked; the three non-localized ones still are.
    assert_eq!(t, Tally { streamed_banks: 8, findings: 0, not_looked_for: 0, not_checked_no_language: 5, not_checked_other: 0 });
}
