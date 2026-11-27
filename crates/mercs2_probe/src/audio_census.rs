//! `audio-census` — which cues the port's audio engine can start and hear, for the banks a recorded
//! boot asked for.
//!
//! The banks are the ones the shipped Lua requested in a `mercs2_autoplay boot --trace` run (its
//! `Sound.LoadBankWithCallback` / `LoadSoundBank` / `LoadWaveBank` / `LoadTempBank` records, names as
//! Lua passed them, `vo_` names already localized), plus any `--bank <name>:<soundbank|wavebank>`. A
//! soundbank request reads the soundbank and the sounddb of that name, a wavebank request the
//! wavebank (`0x00602768`–`0x006027A1`). Each is resolved through the mounted stack the game mounts
//! (`AssetSource::discover`); a requested table no archive holds is listed, not skipped silently.
//!
//! Every cue of the merged catalog is then started through `mercs2_audio::AudioEngine` and one second
//! is rendered to memory: 2D, and with `--at x,y,z` also at that position with the listener where the
//! engine starts it (slot 0 at the origin) and, with `--listener x,y,z`, at that listener position.
//! The engine is never given a device: it keeps its default `NullSink` and `render` returns the
//! frames, so nothing reaches an output device; `run` asserts `has_device()` is false at the end.
//!
//! Output (numbers only): `# bank` / `# missing` lines, one row per cue
//! `guid  start  rms_2d  rms_at_origin_listener  rms_at_listener`, and a tally line per column.

use std::collections::BTreeMap;

use mercs2_core::glam::Vec3;
use mercs2_engine::audio::mixer::rms_i16;
use mercs2_engine::audio::banks::BankKind;
use mercs2_engine::audio::{AudioEngine, Listener};
use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_formats::types::{TYPE_HASH_SOUNDBANK, TYPE_HASH_WAVEBANK};

/// The sounddb asset type (`0xE5273C14`).
const TYPE_HASH_SOUNDDB: u32 = mercs2_engine::audio::sounddb::ASSET_TYPE_SOUNDDB;

/// The sound generator seed the census uses so its picks repeat run to run (the engine seeds from
/// `QueryPerformanceCounter`, code map §11.8): the game generator's pre-draw value `0x94153A94`.
const SEED: u32 = 0x9415_3A94;

/// Frames per tick and ticks per measurement: 1/60 s at the engine's 44,100 Hz mixer, 60 ticks.
const TICK_FRAMES: usize = 735;
const TICKS: usize = 60;

/// One bank request: the name as Lua passed it and whether it asks for the wavebank.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct BankRequest {
    pub name: String,
    pub wave: bool,
}

/// The bank requests of a boot trace, in trace order, without repeats.
pub fn bank_requests(trace: &str) -> Result<Vec<BankRequest>, String> {
    let mut out: Vec<BankRequest> = Vec::new();
    for (n, line) in trace.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let r: serde_json::Value = serde_json::from_str(line).map_err(|e| format!("trace line {}: {e}", n + 1))?;
        if r["kind"] != "engine" || r["ns"] != "Sound" {
            continue;
        }
        let Some(func) = r["fn"].as_str() else { continue };
        let arg = |i: usize| r["args"][i]["v"].as_str().map(str::to_string);
        let req = match func {
            "LoadBankWithCallback" => {
                let name = arg(0).ok_or_else(|| format!("trace line {}: LoadBankWithCallback without a name", n + 1))?;
                let wave = match arg(1).as_deref() {
                    Some("wavebank") => true,
                    Some("soundbank") => false,
                    other => return Err(format!("trace line {}: LoadBankWithCallback({name}) of type {other:?}", n + 1)),
                };
                BankRequest { name, wave }
            }
            "LoadSoundBank" | "LoadTempBank" => {
                BankRequest { name: arg(0).ok_or_else(|| format!("trace line {}: {func} without a name", n + 1))?, wave: false }
            }
            "LoadWaveBank" => {
                BankRequest { name: arg(0).ok_or_else(|| format!("trace line {}: {func} without a name", n + 1))?, wave: true }
            }
            "LoadBank" => return Err(format!("trace line {}: Sound.LoadBank is not read (its target is a VM stub)", n + 1)),
            _ => continue,
        };
        if !out.contains(&req) {
            out.push(req);
        }
    }
    Ok(out)
}

fn parse_vec3(s: &str) -> Result<Vec3, String> {
    let v: Vec<f32> = s.split(',').map(|p| p.trim().parse::<f32>().map_err(|e| format!("{s:?}: {e}"))).collect::<Result<_, _>>()?;
    match v[..] {
        [x, y, z] => Ok(Vec3::new(x, y, z)),
        _ => Err(format!("{s:?} is not x,y,z")),
    }
}

/// Start `guid` (2D or at `at`) on a quiet engine, render one second, return the start result and
/// the largest RMS of a tick.
fn play(eng: &mut AudioEngine, guid: u32, at: Option<Vec3>) -> (String, f32) {
    eng.stop_and_flush_all_sounds();
    for _ in 0..6 {
        eng.tick(1.0 / 60.0);
        eng.render(TICK_FRAMES);
    }
    if let Err(e) = eng.cue_sound(guid, at) {
        let s = format!("{e:?}");
        let kind: String = s.chars().take_while(|c| c.is_alphanumeric() || *c == '(').collect();
        return (kind.trim_end_matches('(').replace('(', ":"), 0.0);
    }
    let mut peak = 0.0f32;
    for _ in 0..TICKS {
        eng.tick(1.0 / 60.0);
        peak = peak.max(rms_i16(&eng.render(TICK_FRAMES)));
    }
    ("started".to_string(), peak)
}

fn bucket(start: &str, rms: f32) -> String {
    match start {
        "started" if rms > 0.0 => "audible".to_string(),
        "started" => "silent".to_string(),
        refused => refused.to_string(),
    }
}

/// `audio-census --wavebanks <wad>... [--audios-dir <dir>] [--language <name>]`: every wavebank table of
/// each WAD through the simulator's wavebank consumer (`wad_simulator::audio::wavebank`), one row per
/// table `wad  asset_hash  stream  records  result`, then a tally. `result` is `ok`, the reader's refusal,
/// or the stream findings; the notes (streams not looked for or not checked) follow the row as `#` lines.
/// An error is returned when any table is refused or has a finding.
fn wavebanks(args: &[String]) -> Result<(), String> {
    use mercs2_formats::ffcs::load_ffcs_archive;
    use mercs2_formats::sges::decompress_block;
    use mercs2_formats::types::TYPE_ID_WAVEBANK;
    use mercs2_formats::ucfx::{extract_data_chunk, walk_decompressed_block};
    use wad_simulator::audio::wavebank::{consume_wavebank_with_options, WavebankConsumeOptions};

    let usage = "audio-census --wavebanks <wad>... [--audios-dir <dir>] [--language <name>] [--audio-manifest <json>]";
    let (mut wads, mut audios, mut language, mut manifest) = (Vec::new(), None, None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--wavebanks" => {}
            "--audios-dir" => audios = Some(std::path::PathBuf::from(it.next().ok_or(usage)?)),
            "--language" => language = Some(it.next().ok_or(usage)?.clone()),
            "--audio-manifest" => manifest = Some(std::path::PathBuf::from(it.next().ok_or(usage)?)),
            s if s.starts_with("--") => return Err(format!("unknown flag {s}: {usage}")),
            s => wads.push(s.to_string()),
        }
    }
    if wads.is_empty() {
        return Err(usage.to_string());
    }
    let map = manifest.as_deref().map(|p| {
        wad_simulator::simulate::load_clip_pws_map(p).ok_or_else(|| format!("--audio-manifest {}: no clip names a .pws file", p.display()))
    });
    let map = map.transpose()?;
    let opts = WavebankConsumeOptions { audios_dir: audios.as_deref(), language: language.as_deref(), clip_pws_map: map.as_ref() };
    let (mut tables, mut refused, mut findings, mut notes) = (0usize, 0usize, 0usize, 0usize);
    println!("wad\tasset_hash\tstream\trecords\tresult");
    for wad in &wads {
        let label = std::path::Path::new(wad).file_name().map_or(wad.clone(), |n| n.to_string_lossy().into_owned());
        let mut f = std::fs::File::open(wad).map_err(|e| format!("{wad}: {e}"))?;
        let size = f.metadata().map_err(|e| format!("{wad}: {e}"))?.len();
        let arch = load_ffcs_archive(&mut f, size).map_err(|e| format!("{wad}: {e}"))?;
        let mut blocks: Vec<u16> =
            arch.aset.iter().filter(|a| a.type_id == TYPE_ID_WAVEBANK).map(|a| a.block_index()).collect();
        blocks.sort_unstable();
        blocks.dedup();
        for b in blocks {
            let dec = decompress_block(&mut f, &arch.indx, b).map_err(|e| format!("{wad} block {b}: {e}"))?;
            let (parsed, _) = walk_decompressed_block(&dec, "audio-census");
            for (i, e) in parsed.entries.iter().enumerate() {
                if e.type_hash != TYPE_HASH_WAVEBANK {
                    continue;
                }
                let body = extract_data_chunk(&parsed.containers[i])
                    .ok_or_else(|| format!("{wad} block {b}: wavebank 0x{:08X} has no data chunk", e.name_hash))?;
                let slice = mercs2_formats::safe_slice::SafeSlice::new(body.to_vec(), "audio-census");
                tables += 1;
                match consume_wavebank_with_options(&slice, e.name_hash, opts) {
                    Err(err) => {
                        refused += 1;
                        println!("{label}\t0x{:08X}\t-\t-\trefused: {err}", e.name_hash);
                    }
                    Ok(wb) => {
                        findings += wb.stream_findings.len();
                        notes += wb.stream_notes.len();
                        let result = if wb.stream_findings.is_empty() { "ok".to_string() } else { wb.stream_findings.join(" | ") };
                        println!(
                            "{label}\t0x{:08X}\t{}\t{}\t{result}",
                            e.name_hash,
                            wb.stream_name.as_deref().unwrap_or("-"),
                            wb.clips.len()
                        );
                        for n in &wb.stream_notes {
                            println!("# {n}");
                        }
                    }
                }
            }
        }
    }
    println!("# tables {tables}, refused {refused}, stream findings {findings}, stream notes {notes}");
    if refused > 0 || findings > 0 {
        return Err(format!("{refused} tables refused, {findings} stream findings"));
    }
    Ok(())
}

pub fn run(wadpath: &str, args: &[String]) -> Result<(), String> {
    if args.first().map(String::as_str) == Some("--wavebanks") {
        return wavebanks(args);
    }
    let usage = "audio-census <boot-trace.ndjson> <out.tsv> [--bank <name>:<soundbank|wavebank>]... [--at x,y,z] [--listener x,y,z]   |   audio-census --wavebanks <wad>... [--audios-dir <dir>] [--language <name>]";
    let mut positional = Vec::new();
    let mut extra = Vec::new();
    let (mut at, mut listener) = (None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--wad" => {
                it.next();
            }
            "--bank" => {
                let v = it.next().ok_or(usage)?;
                let (name, kind) = v.split_once(':').ok_or_else(|| format!("--bank {v:?}: {usage}"))?;
                let wave = match kind {
                    "wavebank" => true,
                    "soundbank" => false,
                    _ => return Err(format!("--bank {v:?}: type must be soundbank or wavebank")),
                };
                extra.push(BankRequest { name: name.to_string(), wave });
            }
            "--at" => at = Some(parse_vec3(it.next().ok_or(usage)?)?),
            "--listener" => listener = Some(parse_vec3(it.next().ok_or(usage)?)?),
            s if s.starts_with("--") => return Err(format!("unknown flag {s}: {usage}")),
            s => positional.push(s.to_string()),
        }
    }
    let [trace_path, out_path] = &positional[..] else { return Err(usage.to_string()) };
    if listener.is_some() && at.is_none() {
        return Err("--listener needs --at".to_string());
    }
    let trace = std::fs::read_to_string(trace_path).map_err(|e| format!("{trace_path}: {e}"))?;
    let mut requests = bank_requests(&trace)?;
    for r in extra {
        if !requests.contains(&r) {
            requests.push(r);
        }
    }

    let mut assets = mercs2_engine::asset::AssetSource::discover(wadpath, &[])?;
    let mut eng = AudioEngine::default();
    eng.set_rng_seed(SEED);
    let mut out = String::new();
    for r in &requests {
        let kind = if r.wave { BankKind::Wave } else { BankKind::Sound };
        if !eng.banks.load(&r.name, kind, None) {
            return Err(format!("the bank manager refused {} ({kind:?})", r.name));
        }
    }
    // The same path the game serves Lua's requests by (`AudioEngine::serve_bank_requests`), each table
    // read through the mounted stack.
    eng.serve_bank_requests(|ty, name| {
        let Some(c) = assets.resolve(ty, pandemic_hash_m2(name))? else { return Ok(None) };
        let b = mercs2_formats::ucfx::extract_chunk_body(&c, b"data").ok_or_else(|| format!("{name} (type 0x{ty:08X}) has no data chunk"))?;
        let kind = match ty {
            TYPE_HASH_WAVEBANK => "wavebank",
            TYPE_HASH_SOUNDBANK => "soundbank",
            TYPE_HASH_SOUNDDB => "sounddb",
            _ => "?",
        };
        out.push_str(&format!("# bank\t{name}\t{kind}\t{} bytes\n", b.len()));
        Ok(Some(b))
    })?;
    for (name, kind) in eng.banks.pending() {
        out.push_str(&format!("# missing\t{name}\t{kind:?}\n"));
    }
    let guids: Vec<u32> = eng.sounddb.cues.iter().map(|c| c.guid).collect();
    out.push_str(&format!("# {} requests, {} catalog cues\n", requests.len(), guids.len()));
    out.push_str("guid\tstart\trms_2d\trms_at_origin_listener\trms_at_listener\n");

    let mut tally: [BTreeMap<String, usize>; 3] = Default::default();
    for &g in &guids {
        let (start, rms2d) = play(&mut eng, g, None);
        let mut row = format!("0x{g:08X}\t{start}\t{rms2d:.1}");
        *tally[0].entry(bucket(&start, rms2d)).or_default() += 1;
        if let Some(pos) = at {
            let (s0, r0) = play(&mut eng, g, Some(pos));
            *tally[1].entry(bucket(&s0, r0)).or_default() += 1;
            row.push_str(&format!("\t{r0:.1}"));
            if let Some(l) = listener {
                eng.set_listener(0, Listener { active: true, position: l, ..Listener::default() });
                let (s1, r1) = play(&mut eng, g, Some(pos));
                eng.set_listener(0, Listener { active: true, ..Listener::default() });
                *tally[2].entry(bucket(&s1, r1)).or_default() += 1;
                row.push_str(&format!("\t{r1:.1}"));
            }
        }
        out.push_str(&row);
        out.push('\n');
    }
    for (label, t) in ["2d", "at_origin_listener", "at_listener"].iter().zip(&tally) {
        if !t.is_empty() {
            out.push_str(&format!("# tally {label}: {t:?}\n"));
        }
    }
    assert!(!eng.has_device(), "audio-census renders to memory only");
    std::fs::write(out_path, &out).map_err(|e| format!("{out_path}: {e}"))?;
    for line in out.lines().filter(|l| l.starts_with("# tally") || l.starts_with("# missing") || l.contains("catalog cues")) {
        println!("{line}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The trace's records as `mercs2_autoplay` writes them (`mrxsoundbanks:58`): the name as Lua
    /// passed it, localized for `vo_` banks, and the type string; repeats are dropped.
    #[test]
    fn a_boot_traces_bank_requests_are_read_in_order() {
        let trace = concat!(
            r#"{"argc":3,"args":[{"t":"str","v":"ambience"},{"t":"str","v":"wavebank"},{"t":"tt6"}],"fn":"LoadBankWithCallback","kind":"engine","ns":"Sound","seq":1}"#,
            "\n",
            r#"{"argc":3,"args":[{"t":"str","v":"vo_mattias.english"},{"t":"str","v":"soundbank"},{"t":"tt6"}],"fn":"LoadBankWithCallback","kind":"engine","ns":"Sound","seq":2}"#,
            "\n",
            r#"{"argc":1,"args":[{"t":"str","v":"CITY"}],"fn":"SetReverbPreset","kind":"engine","ns":"Sound","seq":3}"#,
            "\n",
            r#"{"argc":3,"args":[{"t":"str","v":"ambience"},{"t":"str","v":"wavebank"},{"t":"tt6"}],"fn":"LoadBankWithCallback","kind":"engine","ns":"Sound","seq":4}"#,
            "\n",
            r#"{"argc":1,"args":[{"t":"str","v":"vo_misc.english"}],"fn":"LoadTempBank","kind":"engine","ns":"Sound","seq":5}"#,
            "\n",
        );
        assert_eq!(
            bank_requests(trace).unwrap(),
            vec![
                BankRequest { name: "ambience".into(), wave: true },
                BankRequest { name: "vo_mattias.english".into(), wave: false },
                BankRequest { name: "vo_misc.english".into(), wave: false },
            ]
        );
    }

    #[test]
    fn a_bank_request_of_another_type_is_refused() {
        let trace = r#"{"argc":2,"args":[{"t":"str","v":"x"},{"t":"str","v":"musicbank"}],"fn":"LoadBankWithCallback","kind":"engine","ns":"Sound","seq":1}"#;
        assert!(bank_requests(trace).unwrap_err().contains("musicbank"));
    }
}
