//! Gate A2: `mercs2_anim::graph::Sampler::evaluate` against the exe's `0x745200` and `0x745900`, run in the notes emulator
//! ([`a2_sampler_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/a2_sampler_emu.py))
//! on live nodes of the mid-mission capture, with the real Havok `sampleTracks` of each node's animation running from the exe's bytes.
//!
//! `mercs2_anim/gate_data/a2/a2_sampler_mid_mission.tsv`: per case a live clip, a time, the skeleton's bone hashes and reference pose,
//! the map `0x745900` built and the twelve words of every bone of the result; plus the exe's other branches on one node (the mode bits
//! forced to 1 and 2, no binding).
//!
//! `the_map_and_the_record_copy_are_bit_exact` feeds the exe's own track transforms back in and compares all twelve words of
//! every bone.
//!
//! Game-gated: built by the `retail` feature.

use mercs2_anim::graph::{BonePose, Sampler, SamplerClip, SamplerReference, NO_TRACK};
use std::collections::HashMap;

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn words(s: &str) -> Vec<u32> {
    s.split(',').map(hex).collect()
}

struct Case {
    clip: u32,
    time: f32,
    duration: f32,
    /// `live`, `mode1` / `mode2` (the node's mode bits forced), `nobind` (no binding).
    variant: String,
    skeleton: usize,
    map: Vec<u16>,
    tracks: Vec<u32>,
    out: Vec<[u32; 12]>,
}

struct Skeleton {
    hashes: Vec<u32>,
    reference: Vec<BonePose>,
}

fn pose_of(w: &[u32]) -> BonePose {
    let f = |i: usize| f32::from_bits(w[i]);
    BonePose { translation: [f(0), f(1), f(2), f(3)], rotation: [f(4), f(5), f(6), f(7)], scale: [f(8), f(9), f(10), f(11)] }
}

fn words_of(p: &BonePose) -> [u32; 12] {
    let mut o = [0u32; 12];
    for (i, v) in p.translation.iter().chain(&p.rotation).chain(&p.scale).enumerate() {
        o[i] = v.to_bits();
    }
    o
}

fn table() -> (Vec<Skeleton>, Vec<Case>) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../mercs2_anim/gate_data/a2/a2_sampler_mid_mission.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let (mut skels, mut cases): (Vec<Skeleton>, Vec<Case>) = (Vec::new(), Vec::new());
    for l in text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).skip(1) {
        let r: Vec<&str> = l.split('\t').collect();
        let n: usize = r[1].parse().unwrap();
        match r[0] {
            "skel" => skels.push(Skeleton { hashes: words(r[3]), reference: Vec::new() }),
            "ref" => skels[n].reference.push(pose_of(&words(r[3]))),
            "case" => {
                let head = r[3].split(',').collect::<Vec<_>>();
                cases.push(Case {
                    clip: hex(r[2]),
                    time: f32::from_bits(hex(head[0])),
                    duration: f32::from_bits(hex(head[4])),
                    variant: head[5].to_string(),
                    skeleton: head[2].parse().unwrap(),
                    map: r[4].split(',').map(|m| u16::from_str_radix(m, 16).unwrap()).collect(),
                    tracks: Vec::new(),
                    out: Vec::new(),
                });
            }
            "trk" => cases[n].tracks = words(r[3]),
            "out" => cases[n].out.push(words(r[3]).try_into().unwrap()),
            k => panic!("unknown row kind {k}"),
        }
    }
    (skels, cases)
}

/// The sampler the case's node was: time, mode bits (`0x40` low two bits) and clip (none for `nobind`).
fn sampler_of(c: &Case) -> Sampler {
    let mut s = Sampler::new();
    s.time = c.time;
    s.flags = match c.variant.as_str() {
        "mode1" => 1,
        "mode2" => 2,
        _ => 3,
    };
    if c.variant != "nobind" {
        s.clip = Some(SamplerClip { hash: c.clip, duration: c.duration, root_speed: 0.0, events: Vec::new(), track_bones: c.tracks.clone() });
    }
    s
}

#[test]
fn the_map_and_the_record_copy_are_bit_exact() {
    let (skels, cases) = table();
    assert_eq!(cases.len(), 72);
    let mut variants: HashMap<&str, usize> = HashMap::new();
    for (n, c) in cases.iter().enumerate() {
        *variants.entry(c.variant.as_str()).or_default() += 1;
        let sk = &skels[c.skeleton];
        let mut s = sampler_of(c);
        // the exe's own transform of each mapped track, read back off the bone it drives
        let mut tracks = vec![BonePose::ZERO; c.tracks.len()];
        for (b, &m) in c.map.iter().enumerate() {
            if m != NO_TRACK {
                tracks[m as usize] = pose_of(&c.out[b]);
            }
        }
        let reference = SamplerReference { bone_hashes: &sk.hashes, pose: &sk.reference };
        let got = s.evaluate(&reference, |_| Ok(tracks)).unwrap_or_else(|e| panic!("case {n}: {e}"));
        if c.variant != "nobind" {
            assert_eq!(s.track_map, c.map, "case {n}: the track map");
        }
        assert_eq!(got.len(), c.out.len(), "case {n}: bone count");
        for (b, (g, want)) in got.iter().zip(&c.out).enumerate() {
            assert_eq!(words_of(g), *want, "case {n} ({}) bone {b}: map {:04X}", c.variant, c.map[b]);
        }
    }
    assert_eq!(variants["live"], 69);
    assert_eq!((variants["mode1"], variants["mode2"], variants["nobind"]), (1, 1, 1));
}

