//! Gate A5: the clip-asset loader `FUN_0067A7F0` ([`mercs2_engine::game_world::load_clip_asset`]) from the retail
//! `vz.wad` against the assets the exe built, read from the mid-mission capture (asset → struct): the 105 distinct
//! Havok clips every sampler of the capture holds, the four live civilians' S0..S3 first. Every one of them starts its root
//! track at a zero translation, so this table does not tell the inverse `0x824A00` from a plain subtraction (negative
//! control run); rounding the square root to a float before the divide does fail it (`0xFCC2600C`)
//! ([`a5_clip_assets_capture.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/a5_clip_assets_capture.py)).
//!
//! `gate_data/npc_actors/a5_clip_assets.tsv`, numbers only: per clip the type word (`+0x14`), the duration
//! (`[+0x1C]+0xC`), the root speed (`+0x4C`), the root delta (`+0x2C..+0x48`, not held by the port's asset), the track
//! bone hashes (`+0x18`) and the events (`+0x28`: time, `+4`, `+8`). Compared bit for bit.
//!
//! Game-gated: built by the `retail` feature.

use mercs2_engine::game_world::load_clip_asset;
use mercs2_engine::wad;

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

struct Expected {
    clip: u32,
    kind: u16,
    duration: u32,
    root_speed: u32,
    tracks: usize,
    bones: Vec<u32>,
    events: Vec<[u32; 3]>,
}

fn table() -> Vec<Expected> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/npc_actors/a5_clip_assets.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut out: Vec<Expected> = Vec::new();
    for l in text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).skip(1) {
        let r: Vec<&str> = l.split('\t').collect();
        let clip = hex(r[1]);
        match r[0] {
            "asset" => out.push(Expected {
                clip,
                kind: u16::from_str_radix(r[2], 16).unwrap(),
                duration: hex(r[3]),
                root_speed: hex(r[4]),
                tracks: r[7].parse().unwrap(),
                bones: Vec::new(),
                events: Vec::new(),
            }),
            "bones" => {
                let e = out.last_mut().filter(|e| e.clip == clip).unwrap_or_else(|| panic!("bones row of 0x{clip:08X} out of order"));
                assert_eq!(r[2].parse::<usize>().unwrap(), e.bones.len());
                e.bones.push(hex(r[3]));
            }
            "event" => {
                let e = out.last_mut().filter(|e| e.clip == clip).unwrap_or_else(|| panic!("event row of 0x{clip:08X} out of order"));
                assert_eq!(r[2].parse::<usize>().unwrap(), e.events.len());
                e.events.push([hex(r[3]), hex(r[4]), hex(r[5])]);
            }
            k => panic!("unknown row kind {k}"),
        }
    }
    out
}

fn vz_wad_path() -> String {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string()
}

#[test]
fn the_loader_builds_the_captured_clip_assets_as_the_exe_did() {
    let expected = table();
    assert_eq!(expected.len(), 105, "the capture's distinct Havok clip assets");
    let path = vz_wad_path();
    let mut w = wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    for e in &expected {
        let a = load_clip_asset(&mut w, e.clip).unwrap_or_else(|err| panic!("{err}"));
        let c = &a.clip;
        let what = format!("clip 0x{:08X}", e.clip);
        assert_eq!(a.kind, e.kind, "{what}: type word");
        assert_eq!(c.hash, e.clip, "{what}: name hash");
        assert_eq!(c.duration.to_bits(), e.duration, "{what}: duration {} vs {}", c.duration, f32::from_bits(e.duration));
        assert_eq!(e.bones.len(), e.tracks, "{what}: table bone count");
        assert_eq!(c.track_bones, e.bones, "{what}: track bone hashes");
        let got: Vec<[u32; 3]> = c.events.iter().map(|v| [v.time.to_bits(), v.a, v.b]).collect();
        assert_eq!(got, e.events, "{what}: events");
        assert_eq!(c.root_speed.to_bits(), e.root_speed, "{what}: root speed {} vs {}", c.root_speed, f32::from_bits(e.root_speed));
    }
    println!("A5: {} clip assets equal the capture's", expected.len());
}
