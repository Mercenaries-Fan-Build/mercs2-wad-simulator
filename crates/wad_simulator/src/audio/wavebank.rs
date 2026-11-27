//! Engine-accurate wavebank consumption (LoadWaveBank path).
//!
//! The table is read through [`mercs2_audio::wave::WavebankFile`], the one reader of the `wavebank`
//! layout (every record, the PCM16 embedded blobs and the streamed `.pws` references). A body outside
//! that layout is a hard [`WaveError`].
//!
//! A streamed bank's samples are in a `.pws` file the engine opens when a wave first needs it, not when the
//! bank loads: slot 0 of the stream table (`0x02D70000`) scans the six entries the boot script's
//! `OpenStreamFile` calls made (`mrxsoundbanks.lua:105-107`: `vo_stream.pws`, `music.pws`, `ambience.pws`)
//! for the bank's `+0x18` name, and on a miss opens that name as a file path (`0x035F0000` ->
//! `FUN_00827340`). The boot script's file is `<Audios>\<stem>.pws`, with `.<language>` after the stem when
//! the stem starts with `vo_` (`_GetLocalizedName`, `mrxsoundbanks.lua:80-87`). A file that cannot be
//! opened leaves an entry holding an invalid handle: the wave is still created and its reads fail.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use mercs2_audio::wave::{stream_name_field, WaveData, WaveError, WaveRecord, WavebankFile, HEADER_SIZE, RECORD_SIZE};
use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_formats::ima;
use mercs2_formats::safe_slice::SafeSlice;

/// The stream files the boot script opens, as the aliases it passes to `Sound.OpenStreamFile`
/// (`mrxsoundbanks.lua:105-107`).
pub const BOOT_STREAM_ALIASES: [&str; 3] = ["vo_stream.pws", "music.pws", "ambience.pws"];

/// A stem starting with this gets `.<language>` in its file name (`mrxsoundbanks.lua:80-87`).
const LOCALIZED_PREFIX: &str = "vo_";

#[derive(Debug, Clone)]
pub struct WaveClip {
    pub clip_hash: u32,
    pub channels: u8,
    /// Record `+0x06`: bytes per sample (2) in an embedded bank, 4 in a streamed one.
    pub format: u8,
    pub sample_rate: u32,
    /// Record `+0x10` ([`WaveRecord::length`]).
    pub length: u32,
    /// Embedded: the blob's offset in the bank body. Streamed: the byte offset in the `.pws`.
    pub data_offset: u32,
    /// Record `+0x0C`: the data's size in bytes.
    pub data_size: u32,
    pub external_stream: bool,
}

#[derive(Debug)]
pub struct LoadedWavebank {
    pub self_hash: u32,
    /// The `.pws` name at `+0x18` of a streamed bank.
    pub stream_name: Option<String>,
    pub clips: Vec<WaveClip>,
    pub issues: Vec<String>,
    pub streaming_clip_count: usize,
    /// Fatal: the stream file the engine opens for this bank is not there, or does not hold what the
    /// records address.
    pub stream_findings: Vec<String>,
    /// Not findings: the streams this run did not look for or could not check, and why.
    pub stream_notes: Vec<String>,
}

#[derive(Clone, Copy, Default)]
pub struct WavebankConsumeOptions<'a> {
    /// Directory containing external `.pws` streaming files (e.g. `Data/Audios`).
    pub audios_dir: Option<&'a Path>,
    /// The language the game is simulated in (`Gui.GetLanguageName()`, e.g. `english`). Only that
    /// language's localized streams are resolved; none given means localized streams are not checked.
    pub language: Option<&'a str>,
    /// Clip hash → `.pws` file name in `audios_dir` (the DLC port's `dlc_audio_manifest.json`). It names the
    /// file of each clip of a stream the boot script does not open (the DLC's `vo_stream_DLCTest.pws`).
    pub clip_pws_map: Option<&'a HashMap<u32, String>>,
}

pub fn consume_wavebank(body: &SafeSlice, asset_hash: u32) -> Result<LoadedWavebank, WaveError> {
    consume_wavebank_with_options(body, asset_hash, WavebankConsumeOptions::default())
}

/// Read one wavebank table. `asset_hash` is its ASET name hash: for a localized stream bank that is
/// `m2("<stem>.<language>")`, which is how the bank's language is told.
pub fn consume_wavebank_with_options(
    body: &SafeSlice,
    asset_hash: u32,
    opts: WavebankConsumeOptions<'_>,
) -> Result<LoadedWavebank, WaveError> {
    let bytes = body.as_bytes();
    let file = WavebankFile::parse(bytes)?;
    let records_off = HEADER_SIZE + file.stream_name.as_deref().map_or(0, |n| stream_name_field(n.len()));

    let mut issues = Vec::new();
    let mut clips = Vec::with_capacity(file.records.len());
    let mut streaming_clip_count = 0usize;
    for (i, r) in file.records.iter().enumerate() {
        let (data_offset, data_size, external_stream) = match &r.data {
            WaveData::Embedded(blob) => {
                let at = records_off + i * RECORD_SIZE;
                let rel = u32::from_le_bytes(bytes[at + 32..at + 36].try_into().expect("parse read this field"));
                (at as u32 + rel, blob.len() as u32, false)
            }
            WaveData::Streamed { offset, size, .. } => {
                streaming_clip_count += 1;
                (*offset, *size, true)
            }
        };
        if r.sample_rate < 8000 || r.sample_rate > 48000 {
            issues.push(format!(
                "clip[{i}] 0x{:08X}: sample_rate {} outside [8000, 48000]",
                r.clip_hash, r.sample_rate
            ));
        }
        clips.push(WaveClip {
            clip_hash: r.clip_hash,
            channels: r.channels,
            format: r.format,
            sample_rate: r.sample_rate,
            length: r.length,
            data_offset,
            data_size,
            external_stream,
        });
    }

    let mut stream_findings = Vec::new();
    let mut stream_notes = Vec::new();
    if let (Some(name), Some(dir)) = (file.stream_name.as_deref(), opts.audios_dir) {
        check_stream(name, asset_hash, &file.records, dir, opts, &mut stream_findings, &mut stream_notes);
    }

    Ok(LoadedWavebank {
        self_hash: file.bank_hash,
        stream_name: file.stream_name,
        clips,
        issues,
        streaming_clip_count,
        stream_findings,
        stream_notes,
    })
}

/// The stem of a `.pws` name, as the boot script strips it (`string.find(name, ".pws")`).
fn stem_of(name: &str) -> &str {
    name.strip_suffix(".pws").unwrap_or(name)
}

/// Resolve the file the engine opens for a streamed bank's `+0x18` name and check what the records
/// address in it.
fn check_stream(
    name: &str,
    asset_hash: u32,
    records: &[WaveRecord],
    dir: &Path,
    opts: WavebankConsumeOptions<'_>,
    findings: &mut Vec<String>,
    notes: &mut Vec<String>,
) {
    let language = opts.language;
    let label = format!("wavebank 0x{asset_hash:08X} (stream {name})");
    if !BOOT_STREAM_ALIASES.iter().any(|a| a.eq_ignore_ascii_case(name)) {
        check_manifest_streams(&label, name, records, dir, opts.clip_pws_map, findings, notes);
        return;
    }
    let stem = stem_of(name);
    let file_name = if stem.starts_with(LOCALIZED_PREFIX) {
        let Some(language) = language else {
            notes.push(format!("{label}: not checked: no simulated language given"));
            return;
        };
        if asset_hash != pandemic_hash_m2(&format!("{stem}.{language}")) {
            notes.push(format!(
                "{label}: not looked for: this bank is not m2(\"{stem}.{language}\"), the bank of the simulated \
                 language {language}"
            ));
            return;
        }
        format!("{stem}.{language}.pws")
    } else {
        format!("{stem}.pws")
    };

    let Some(path) = find_case_insensitive(dir, &file_name) else {
        findings.push(format!(
            "{label}: {file_name} is not in {}: the engine opens it at first use (0x02D70000 -> 0x035F0000 -> \
             FUN_00827340), gets an invalid handle, creates the wave, and its reads fail; the bank loads",
            dir.display()
        ));
        return;
    };
    let all: Vec<(usize, &WaveRecord)> = records.iter().enumerate().collect();
    verify_records(&label, &path, &all, findings);
}

/// A stream the boot script does not open: the engine opens its `+0x18` name as a file path at first use
/// (`0x02D70000` -> `0x035F0000` -> `FUN_00827340`), which is not a path under `dir`. The manifest names the
/// file in `dir` each clip lives in; the clips it names are checked like a boot alias's, the others are
/// listed as not checked.
fn check_manifest_streams(
    label: &str,
    name: &str,
    records: &[WaveRecord],
    dir: &Path,
    map: Option<&HashMap<u32, String>>,
    findings: &mut Vec<String>,
    notes: &mut Vec<String>,
) {
    let aliases = BOOT_STREAM_ALIASES.join(", ");
    let Some(map) = map else {
        notes.push(format!(
            "{label}: not checked: {name} is not one of the aliases the boot script opens ({aliases}) and no audio \
             manifest names its clips' files"
        ));
        return;
    };
    let mut by_file: BTreeMap<&str, Vec<(usize, &WaveRecord)>> = BTreeMap::new();
    let mut unnamed = 0usize;
    for (i, r) in records.iter().enumerate() {
        match map.get(&r.clip_hash) {
            Some(file) => by_file.entry(file.as_str()).or_default().push((i, r)),
            None => unnamed += 1,
        }
    }
    if unnamed > 0 {
        notes.push(format!(
            "{label}: not checked: {unnamed} of {} clips are not in the audio manifest and {name} is not one of the \
             aliases the boot script opens ({aliases})",
            records.len()
        ));
    }
    for (file_name, recs) in by_file {
        let file_label = format!("{label} via the audio manifest ({} clips)", recs.len());
        match find_case_insensitive(dir, file_name) {
            Some(path) => verify_records(&file_label, &path, &recs, findings),
            None => findings.push(format!(
                "{file_label}: {file_name} is not in {}: its streamed cues have nothing to read",
                dir.display()
            )),
        }
    }
}

/// The file in `dir` whose name equals `want` ignoring ASCII case (the engine opens names on Windows).
fn find_case_insensitive(dir: &Path, want: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(want)))
}

/// Every streamed record's byte range lies inside the file and decodes through the exe's block
/// decoders to at least the record's `+0x10` PCM16 bytes. `records` carry their index in the bank.
fn verify_records(label: &str, path: &Path, records: &[(usize, &WaveRecord)], findings: &mut Vec<String>) {
    let shown = path.display();
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(e) => {
            findings.push(format!("{label}: {shown} cannot be opened: {e}"));
            return;
        }
    };
    let len = match file.metadata() {
        Ok(m) => m.len(),
        Err(e) => {
            findings.push(format!("{label}: {shown} cannot be measured: {e}"));
            return;
        }
    };
    let (mut past_end, mut undecodable, mut short) = (Vec::new(), Vec::new(), Vec::new());
    let mut buf = Vec::new();
    for &(i, r) in records {
        let WaveData::Streamed { offset, size, .. } = r.data else {
            unreachable!("WavebankFile::parse gives a streamed bank only streamed records");
        };
        let end = u64::from(offset) + u64::from(size);
        if end > len {
            past_end.push((i, end));
            continue;
        }
        buf.resize(size as usize, 0);
        if let Err(e) = file.seek(SeekFrom::Start(u64::from(offset))).and_then(|_| file.read_exact(&mut buf)) {
            findings.push(format!("{label}: {shown}: record {i} at {offset} for {size} bytes cannot be read: {e}"));
            return;
        }
        let decoded = if r.channels == 2 { ima::decode_stereo(&buf) } else { ima::decode_mono(&buf) };
        match decoded {
            Err(e) => undecodable.push((i, e.to_string())),
            Ok(samples) => {
                // A streamed record's `+0x10` is the clip's decoded PCM16 byte count (measured on all
                // 62,421 shipped streamed records: the decoded whole blocks hold it, with under 256 bytes
                // to spare), not its frame count.
                let pcm_bytes = samples.len() as u64 * 2;
                if pcm_bytes < u64::from(r.length) {
                    short.push((i, pcm_bytes, r.length));
                }
            }
        }
    }
    let total = records.len();
    if let Some(&(i, end)) = past_end.first() {
        findings.push(format!(
            "{label}: {shown} is {len} bytes: {} of {total} records end past it, first record {i} at byte {end}",
            past_end.len()
        ));
    }
    if let Some((i, e)) = undecodable.first() {
        findings.push(format!(
            "{label}: {shown}: {} of {total} records do not decode, first record {i}: {e}",
            undecodable.len()
        ));
    }
    if let Some(&(i, got, want)) = short.first() {
        findings.push(format!(
            "{label}: {shown}: {} of {total} records decode to fewer PCM16 bytes than the record's +0x10, first \
             record {i}: {got} < {want}",
            short.len()
        ));
    }
}

pub fn clip_by_hash<'a>(bank: &'a LoadedWavebank, hash: u32) -> Option<&'a WaveClip> {
    bank.clips.iter().find(|c| c.clip_hash == hash)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mercs2_audio::wave::CODEC_STREAM;

    fn pcm_record(clip_hash: u32, frames: u32) -> WaveRecord {
        WaveRecord {
            clip_hash,
            channels: 1,
            format: 2,
            sample_rate: 22050,
            length: frames,
            data: WaveData::Embedded((0..frames * 2).map(|b| b as u8).collect()),
        }
    }

    fn streamed_record(clip_hash: u32, offset: u32, size: u32, frames: u32) -> WaveRecord {
        WaveRecord {
            clip_hash,
            channels: 1,
            format: CODEC_STREAM,
            sample_rate: 44100,
            length: frames,
            data: WaveData::Streamed { offset, size, word_1c: 0 },
        }
    }

    fn slice(file: &WavebankFile) -> SafeSlice {
        SafeSlice::new(file.to_bytes().expect("encode"), "test")
    }

    /// More records than the 29 the former reader took from the table version.
    #[test]
    fn every_record_is_read_and_sized_from_its_own_fields() {
        let records: Vec<_> = (0..40u32).map(|i| pcm_record(0x100 + i, 16 + i)).collect();
        let file = WavebankFile { bank_hash: 0xABCD, stream_name: None, records };
        let wb = consume_wavebank(&slice(&file), 0xABCD).expect("consume");
        assert_eq!(wb.clips.len(), 40);
        let body = file.to_bytes().unwrap();
        for (c, r) in wb.clips.iter().zip(&file.records) {
            let WaveData::Embedded(blob) = &r.data else { unreachable!() };
            assert_eq!((c.format, c.length, c.data_size as usize), (2, r.length, blob.len()));
            assert_eq!(&body[c.data_offset as usize..c.data_offset as usize + blob.len()], blob.as_slice());
        }
        assert!(wb.issues.is_empty() && wb.stream_findings.is_empty() && wb.stream_notes.is_empty());
    }

    #[test]
    fn a_body_outside_the_layout_is_refused() {
        let mut bytes = WavebankFile { bank_hash: 1, stream_name: None, records: vec![pcm_record(5, 8)] }
            .to_bytes()
            .unwrap();
        bytes[0] = 0x1E;
        let err = consume_wavebank(&SafeSlice::new(bytes, "test"), 1).unwrap_err();
        assert_eq!(err, WaveError::BadVersion(0x1E));
    }

    fn stream_bank(name: &str, records: Vec<WaveRecord>) -> WavebankFile {
        WavebankFile { bank_hash: pandemic_hash_m2(stem_of(name)), stream_name: Some(name.to_string()), records }
    }

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wavebank_streams_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// One whole mono IMA block (36 bytes) of silence: header sample 0, step index 0.
    const SILENT_BLOCK: [u8; ima::MONO_BLOCK_SIZE] = [0; ima::MONO_BLOCK_SIZE];

    #[test]
    fn a_missing_localized_stream_is_a_finding_for_the_simulated_language_only() {
        let dir = scratch_dir("missing");
        let bank = stream_bank("vo_stream.pws", vec![streamed_record(7, 0, 36, 64)]);
        let asset = pandemic_hash_m2("vo_stream.english");
        let wb = consume_wavebank_with_options(
            &slice(&bank),
            asset,
            WavebankConsumeOptions { audios_dir: Some(&dir), language: Some("english"), clip_pws_map: None },
        )
        .unwrap();
        assert_eq!(wb.stream_findings.len(), 1, "{:?}", wb.stream_findings);
        assert!(wb.stream_findings[0].contains("vo_stream.english.pws is not in"));
        assert!(wb.stream_findings[0].contains("FUN_00827340"));

        // Another language's bank is not looked for; no language given is not checked: neither a finding.
        let other = pandemic_hash_m2("vo_stream.french");
        let wb = consume_wavebank_with_options(
            &slice(&bank),
            other,
            WavebankConsumeOptions { audios_dir: Some(&dir), language: Some("english"), clip_pws_map: None },
        )
        .unwrap();
        assert!(wb.stream_findings.is_empty());
        assert!(wb.stream_notes[0].contains("not looked for"), "{:?}", wb.stream_notes);
        let wb = consume_wavebank_with_options(
            &slice(&bank),
            asset,
            WavebankConsumeOptions { audios_dir: Some(&dir), language: None, clip_pws_map: None },
        )
        .unwrap();
        assert!(wb.stream_findings.is_empty());
        assert!(wb.stream_notes[0].contains("not checked: no simulated language given"), "{:?}", wb.stream_notes);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_non_localized_stream_is_checked_without_a_language_and_against_its_records() {
        let dir = scratch_dir("music");
        let mut data = Vec::new();
        data.extend_from_slice(&SILENT_BLOCK);
        data.extend_from_slice(&SILENT_BLOCK);
        std::fs::write(dir.join("Music.PWS"), &data).unwrap();
        let opts = WavebankConsumeOptions { audios_dir: Some(&dir), language: None, clip_pws_map: None };

        // Two blocks decode to 256 PCM16 bytes; the records address 0..72 and 36..72 of the file.
        let ok = stream_bank("music.pws", vec![streamed_record(1, 0, 72, 256), streamed_record(2, 36, 36, 128)]);
        let wb = consume_wavebank_with_options(&slice(&ok), 0x1234, opts).unwrap();
        assert!(wb.stream_findings.is_empty() && wb.stream_notes.is_empty(), "{wb:?}");

        let past = stream_bank("music.pws", vec![streamed_record(1, 36, 72, 256)]);
        let wb = consume_wavebank_with_options(&slice(&past), 0x1234, opts).unwrap();
        assert_eq!(wb.stream_findings.len(), 1);
        assert!(wb.stream_findings[0].contains("end past it"), "{:?}", wb.stream_findings);

        // One block decodes to 64 frames = 128 PCM16 bytes.
        let few = stream_bank("music.pws", vec![streamed_record(1, 0, 36, 129)]);
        let wb = consume_wavebank_with_options(&slice(&few), 0x1234, opts).unwrap();
        assert!(wb.stream_findings[0].contains("fewer PCM16 bytes"), "{:?}", wb.stream_findings);

        let mut bad = data.clone();
        bad[2] = 200;
        std::fs::write(dir.join("Music.PWS"), &bad).unwrap();
        let wb = consume_wavebank_with_options(&slice(&ok), 0x1234, opts).unwrap();
        assert!(wb.stream_findings[0].contains("do not decode"), "{:?}", wb.stream_findings);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_stream_the_boot_script_does_not_open_is_checked_through_the_manifest_or_not_checked() {
        let dir = scratch_dir("dlc");
        let bank = stream_bank(
            "vo_stream_DLCTest.pws",
            vec![streamed_record(7, 0, 36, 128), streamed_record(8, 36, 36, 128), streamed_record(9, 0, 36, 128)],
        );
        let run = |map: Option<&HashMap<u32, String>>| {
            consume_wavebank_with_options(
                &slice(&bank),
                0x55,
                WavebankConsumeOptions { audios_dir: Some(&dir), language: Some("english"), clip_pws_map: map },
            )
            .unwrap()
        };

        // No manifest: not checked, never an accept.
        let wb = run(None);
        assert!(wb.stream_findings.is_empty());
        assert!(wb.stream_notes[0].contains("no audio manifest"), "{:?}", wb.stream_notes);

        // Clips 7 and 8 live in dlc.pws (present, two blocks), clip 9 in gone.pws (absent); one clip is unnamed.
        let mut data = Vec::new();
        data.extend_from_slice(&SILENT_BLOCK);
        data.extend_from_slice(&SILENT_BLOCK);
        std::fs::write(dir.join("DLC.pws"), &data).unwrap();
        let map: HashMap<u32, String> =
            [(7, "dlc.pws".to_string()), (8, "dlc.pws".to_string()), (9, "gone.pws".to_string())].into();
        let wb = run(Some(&map));
        assert_eq!(wb.stream_findings.len(), 1, "{:?}", wb.stream_findings);
        assert!(wb.stream_findings[0].contains("gone.pws is not in"), "{:?}", wb.stream_findings);
        assert!(wb.stream_notes.is_empty(), "{:?}", wb.stream_notes);

        // A record past the end of the named file is a finding; a clip the manifest lacks is not checked.
        let short: HashMap<u32, String> = [(7, "dlc.pws".to_string())].into();
        let past = stream_bank("vo_stream_DLCTest.pws", vec![streamed_record(7, 36, 72, 128), streamed_record(8, 0, 36, 128)]);
        let wb = consume_wavebank_with_options(
            &slice(&past),
            0x55,
            WavebankConsumeOptions { audios_dir: Some(&dir), language: None, clip_pws_map: Some(&short) },
        )
        .unwrap();
        assert!(wb.stream_findings[0].contains("end past it"), "{:?}", wb.stream_findings);
        assert!(wb.stream_notes[0].contains("1 of 2 clips are not in the audio manifest"), "{:?}", wb.stream_notes);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
