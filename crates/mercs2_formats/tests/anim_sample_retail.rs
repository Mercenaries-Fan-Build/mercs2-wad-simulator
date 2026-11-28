//! Gate: `AnimClip::sample_local` against the exe's own Havok `sampleTracks`, bit for bit.
//!
//! The tables are the animation vtable slot `+0xC` executed from the pc-v10 exe's bytes in the notes emulator
//! ([`wavelet_sample_gate.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/prop_behaviours/gates/wavelet_sample_gate.py))
//! on the animation objects of the mid-mission capture, with the x87 at the game threads' precision (FCW `0x027F`):
//!
//! * `gate_data/anim_sample/wavelet_sample_mid_mission.tsv`: every animation a clip node plays (21 wavelet, sampler
//!   `0x9F5E40`; one interleaved, sampler `0x9F1830`), keyed by the clip hash and the binding's per-track bone hashes;
//! * `gate_data/anim_sample/delta_sample_mid_mission.tsv`: every distinct delta-compressed animation resident in the
//!   capture (sampler `0x9F2EE0`), found in `vz.wad` by its header and data CRC.
//!
//! Each clip is sampled at eight times: 0, frame 3.5, frame 7.25 (the last frame of a block), 0.37 and 0.81 of the
//! frame range, the duration, 1.25 times the duration and a negative time (a delta clip at five of them: 0, 3.5,
//! 7.25, 0.81 and the negative time). Every one of the ten transform lanes
//! (translation xyz, rotation xyzw, scale xyz) of every track must equal the exe's word. Each clip's data buffer is
//! first checked against the capture's by CRC-32, so a modded archive cannot stand in for the shipped clip.
//!
//! A third test holds the port to a pose the running game itself produced (the live x32dbg capture
//! `tests/fixtures/wavelet_capture_2p567s/`).
//!
//! Game-gated: built by the `retail` feature, reads the `vz.wad` named by the repo-root `.mercs2-local.toml`, and
//! fails if it is absent.

use std::collections::HashMap;
use std::path::Path;

use mercs2_formats::anim::{parse_anim, sample_data, AnimClip};
use mercs2_formats::animgroup::parse_animgroup;
use mercs2_formats::crc32::crc32_mercs2;
use mercs2_formats::ffcs::load_ffcs_archive;
use mercs2_formats::sges::decompress_block;
use mercs2_formats::types::TYPE_ID_ANIMATION;

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn words(s: &str) -> Vec<u32> {
    if s == "-" {
        return Vec::new();
    }
    s.split(',').map(hex).collect()
}

/// One animation of the capture: its header facts and the exe's samples.
struct Clip {
    hash: u32,
    tracks: Vec<u32>,
    num_tracks: usize,
    num_poses: usize,
    duration: u32,
    data_len: usize,
    data_crc: u32,
    samples: Vec<(u32, Vec<u32>)>,
}

fn table(name: &str) -> Vec<Clip> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/anim_sample").join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut clips: Vec<Clip> = Vec::new();
    let mut index: HashMap<usize, usize> = HashMap::new();
    for l in text.lines().filter(|l| !l.starts_with('#')) {
        let r: Vec<&str> = l.split('\t').collect();
        let n: usize = r[1].parse().unwrap();
        match r[0] {
            "clip" => {
                let h: Vec<&str> = r[3].split(',').collect();
                index.insert(n, clips.len());
                clips.push(Clip {
                    hash: hex(r[2]),
                    tracks: words(r[4]),
                    num_tracks: h[1].parse().unwrap(),
                    num_poses: h[3].parse().unwrap(),
                    duration: hex(h[5]),
                    data_len: h[6].parse().unwrap(),
                    data_crc: hex(h[7]),
                    samples: Vec::new(),
                });
            }
            "s" => clips[index[&n]].samples.push((hex(r[2]), words(r[3]))),
            k => panic!("{name}: unknown row kind {k}"),
        }
    }
    clips
}

/// Every Havok animation clip of `vz.wad`: (clip hash, per-track bone hashes, packfile bytes).
fn archive_clips() -> Vec<(u32, Vec<u32>, Vec<u8>)> {
    let wad = mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
    let mut file = std::fs::File::open(&wad).unwrap_or_else(|e| panic!("{}: {e}", wad.display()));
    let size = file.metadata().unwrap().len();
    let archive = load_ffcs_archive(&mut file, size).unwrap_or_else(|e| panic!("{}: {e}", wad.display()));
    let mut blocks: Vec<u16> = archive.aset.iter().filter(|a| a.type_id == TYPE_ID_ANIMATION).map(|a| a.block_index()).collect();
    blocks.sort_unstable();
    blocks.dedup();
    let mut out = Vec::new();
    for b in blocks {
        let data = decompress_block(&mut file, &archive.indx, b).unwrap_or_else(|e| panic!("block {b}: {e}"));
        let group = parse_animgroup(&data).unwrap_or_else(|e| panic!("block {b}: {e}"));
        // a container with no `data` row is a MANM material animation, not a Havok clip
        for c in group.clips.iter().filter(|c| c.havok_len != 0) {
            let pk = c.packfile(&data).unwrap_or_else(|e| panic!("block {b} clip 0x{:08X}: {e}", c.name_hash));
            out.push((c.name_hash, c.binding.track_to_bone_hash.clone(), pk.to_vec()));
        }
    }
    out
}

/// The archive clip that is the capture's animation: same clip hash and track hashes (or, for an animation no node
/// plays, any clip), same header and the same data buffer by CRC.
fn find<'a>(c: &Clip, all: &'a [(u32, Vec<u32>, Vec<u8>)]) -> (AnimClip, &'a [u8]) {
    for (hash, tracks, pk) in all {
        if c.hash != 0 && (*hash != c.hash || *tracks != c.tracks) {
            continue;
        }
        let Ok(data) = sample_data(pk) else { continue };
        if data.len() != c.data_len || crc32_mercs2(data) != c.data_crc {
            continue;
        }
        let clip = parse_anim(pk).unwrap_or_else(|e| panic!("clip 0x{hash:08X}: {e}"));
        assert_eq!((clip.num_tracks, clip.num_frames, clip.duration.to_bits()), (c.num_tracks, c.num_poses, c.duration), "clip 0x{hash:08X}: header");
        return (clip, pk);
    }
    panic!("clip 0x{:08X} (data CRC 0x{:08X}, {} bytes) is not in vz.wad", c.hash, c.data_crc, c.data_len);
}

fn lanes(clip: &AnimClip, time: f32) -> Vec<u32> {
    clip.sample_local(time)
        .iter()
        .flat_map(|q| q.translation.iter().chain(&q.rotation).chain(&q.scale).map(|v| v.to_bits()).collect::<Vec<_>>())
        .collect()
}

fn gate(name: &str, clips_expected: usize, times: usize) {
    let clips = table(name);
    assert_eq!(clips.len(), clips_expected, "{name}: clip count");
    let all = archive_clips();
    let (mut compared, mut wrong) = (0usize, 0usize);
    let mut first: Option<String> = None;
    let mut worst = [0f32; 3];
    let mut worst_at = [[0f32; 3]; 8];
    for c in &clips {
        let (clip, _) = find(c, &all);
        assert_eq!(c.samples.len(), times, "clip 0x{:08X}: sample count", c.hash);
        for (ti, (time, want)) in c.samples.iter().enumerate() {
            let got = lanes(&clip, f32::from_bits(*time));
            assert_eq!(got.len(), want.len(), "clip 0x{:08X}: lane count", c.hash);
            for (k, (g, w)) in got.iter().zip(want).enumerate() {
                compared += 1;
                if g != w {
                    wrong += 1;
                    let group = match k % 10 {
                        0..=2 => 0,
                        3..=6 => 1,
                        _ => 2,
                    };
                    let d = (f32::from_bits(*g) - f32::from_bits(*w)).abs();
                    worst[group] = worst[group].max(d);
                    worst_at[ti][group] = worst_at[ti][group].max(d);
                    first.get_or_insert_with(|| format!("clip 0x{:08X} time {} track {} lane {}: 0x{g:08X} vs the exe's 0x{w:08X}", c.hash, f32::from_bits(*time), k / 10, k % 10));
                }
            }
        }
    }
    println!("{name}: {compared} words compared, {wrong} differ; largest difference translation {:e} rotation {:e} scale {:e}", worst[0], worst[1], worst[2]);
    for (ti, w) in worst_at.iter().take(times).enumerate() {
        println!("  time {ti}: translation {:e} rotation {:e} scale {:e}", w[0], w[1], w[2]);
    }
    assert_eq!(wrong, 0, "{name}: first difference: {}", first.unwrap_or_default());
}

#[test]
fn wavelet_and_interleaved_samples_match_the_exe_bit_for_bit() {
    gate("wavelet_sample_mid_mission.tsv", 22, 8);
}

/// The live x32dbg capture `tests/fixtures/wavelet_capture_2p567s/` (`meta.json`): LtSampleWave `0x9F5E40` of the
/// running game on clip 0x16ADA7C0 (60 tracks, 78 poses, 2.5673 s) at time `0x3FC148A7`, its output pose read after
/// the StRecomposeW call (`0x9F6396`). The clip is found in `vz.wad` by its hash and its data buffer's CRC-32.
#[test]
fn live_capture_pose_matches_bit_for_bit() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/wavelet_capture_2p567s");
    let text = std::fs::read_to_string(dir.join("pose_out.hex")).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    let digits: Vec<u8> = text.bytes().filter(u8::is_ascii_hexdigit).collect();
    let pose: Vec<u8> = digits.chunks(2).map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap()).collect();
    let all = archive_clips();
    let c = Clip { hash: 0x16AD_A7C0, tracks: Vec::new(), num_tracks: 60, num_poses: 78, duration: 0x4024_6E52, data_len: 10965, data_crc: 0xEC27_CF43, samples: Vec::new() };
    let (hash, _, pk) = all.iter().find(|(h, _, _)| *h == c.hash).unwrap_or_else(|| panic!("clip 0x{:08X} is not in vz.wad", c.hash));
    let data = sample_data(pk).unwrap_or_else(|e| panic!("clip 0x{hash:08X}: {e}"));
    assert_eq!((data.len(), crc32_mercs2(data)), (c.data_len, c.data_crc), "clip 0x{hash:08X}: data buffer");
    let clip = parse_anim(pk).unwrap_or_else(|e| panic!("clip 0x{hash:08X}: {e}"));
    assert_eq!((clip.num_tracks, clip.num_frames, clip.duration.to_bits()), (c.num_tracks, c.num_poses, c.duration), "header");
    let want: Vec<u32> = (0..c.num_tracks)
        .flat_map(|t| [0, 4, 8, 16, 20, 24, 28, 32, 36, 40].map(|o| u32::from_le_bytes(pose[48 * t + o..48 * t + o + 4].try_into().unwrap())))
        .collect();
    assert_eq!(lanes(&clip, f32::from_bits(0x3FC1_48A7)), want);
}

#[test]
fn delta_samples_match_the_exe_bit_for_bit() {
    // every distinct delta-compressed animation resident in the mid-mission capture
    gate("delta_sample_mid_mission.tsv", 32, 5);
}
