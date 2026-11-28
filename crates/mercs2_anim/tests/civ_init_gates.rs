//! Gate A1b-3: `mercs2_anim::civ` constructor and Init against the exe's `0x738A60` and `0x738E00` run in the notes emulator
//! ([`a1b_civ_init_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/a1b_civ_init_emu.py))
//! over eleven constructed scenarios: orientations, speed records, unbound and failed lookups, rate ranges, bone tables
//! with missing and colliding hashes.
//!
//! `gate_data/a1b/a1b_civ_init_constructed.tsv`, numbers only (floats as f32 bit patterns): per scenario the inputs (`in` rows),
//! every word of the 0x344-byte node after the constructor (`ctor`) and after Init (`init`), the four blend tracks' words
//! (`ctor_track`, `init_track`) and the setup words of the two Havok leg solvers Init builds (`solver`).
//!
//! Words compared: the node's fields, the samplers' time, rate, reciprocal, flags byte, owner, handle and bound clip, the four
//! tracks, the blend's count and single, the root fixup's bone, angles, offset and saved transform, the foot placement's key,
//! offsets, position, stamp, orientation and enable bytes, and the leg bone indices. Not compared: vtable and port words, the
//! output-count / evaluated flag words of each node (`+0x04..+0x28`, `+0x1C`), the root fixup's `+0x4C` counter and the Result
//! node's port words (`+0x2CC..+0x2F8`): the graph's topology, which this port holds as its own structure.

use mercs2_anim::civ::{CivInit, CivLandMovement};
use mercs2_anim::foot_placement::{EntityTransform, FootPlacement};
use mercs2_anim::graph::{AnimAsset, BoneTable, ClipEvent, ClipLookup, SamplerClip};
use std::collections::HashMap;

/// The scratch address of the first scripted asset and the stride between them (`a1b_civ_init_emu.py`).
const ASSET_BASE: u32 = 0x7003_0000;
const ASSET_STRIDE: u32 = 0x1000;
/// The owner the constructor is given (`OWNER`).
const OWNER: u32 = 0x60A0_C0DE;

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn f(s: &str) -> f32 {
    f32::from_bits(hex(s))
}

fn rows() -> Vec<Vec<String>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/a1b/a1b_civ_init_constructed.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).skip(1).map(|l| l.split('\t').map(str::to_string).collect()).collect()
}

struct Scenario {
    name: String,
    guid: u32,
    handles: [u32; 4],
    lookups: [ClipLookup; 4],
    assets: Vec<(u32, AnimAsset)>,
    quat: [f32; 4],
    speeds: [f32; 3],
    bones: BoneTable,
    words: HashMap<(&'static str, u32), u32>,
    tracks: HashMap<(&'static str, u32, u32), u32>,
    solvers: Vec<[u16; 3]>,
}

fn scenario(all: &[Vec<String>], name: &str) -> Scenario {
    let mine: Vec<&Vec<String>> = all.iter().filter(|r| r[1] == name).collect();
    let inp = |what: &str| mine.iter().filter(|r| r[0] == "in" && r[2] == what).copied().collect::<Vec<_>>();
    let guid = hex(&inp("guid")[0][3]);
    let mut handles = [0u32; 4];
    for r in inp("handle") {
        handles[r[3].parse::<usize>().unwrap()] = hex(&r[4]);
    }
    let mut lookups = [ClipLookup::NONE; 4];
    for r in inp("lookup") {
        lookups[r[3].parse::<usize>().unwrap()] = ClipLookup { clip: hex(&r[4]), min: f(&r[5]), max: f(&r[6]) };
    }
    let events: Vec<&&Vec<String>> = mine.iter().filter(|r| r[0] == "in" && r[2] == "event").collect();
    let assets = inp("asset")
        .iter()
        .map(|r| {
            let hash = hex(&r[3]);
            let evs: Vec<ClipEvent> =
                events.iter().filter(|e| hex(&e[3]) == hash).map(|e| ClipEvent { time: f(&e[5]), a: hex(&e[6]), b: hex(&e[7]) }).collect();
            assert_eq!(evs.len(), r[7].parse::<usize>().unwrap(), "{name}: events of asset {hash:08X}");
            (hash, AnimAsset { kind: u16::from_str_radix(&r[4], 16).unwrap(), clip: SamplerClip { hash, duration: f(&r[5]), root_speed: f(&r[6]), events: evs, track_bones: Vec::new() } })
        })
        .collect();
    let q = inp("quat")[0];
    let sp = inp("speeds")[0];
    let sk = inp("skeleton")[0];
    let size: usize = sk[3].parse().unwrap();
    let mut hashes = vec![0u32; size];
    let mut values = vec![0u32; size];
    for r in inp("bone") {
        let i: usize = r[3].parse().unwrap();
        hashes[i] = hex(&r[4]);
        values[i] = hex(&r[5]);
    }
    let mut words = HashMap::new();
    let mut tracks = HashMap::new();
    for r in &mine {
        match r[0].as_str() {
            "ctor" => {
                words.insert(("ctor", hex(&r[2])), hex(&r[3]));
            }
            "init" => {
                words.insert(("init", hex(&r[2])), hex(&r[3]));
            }
            "ctor_track" => {
                tracks.insert(("ctor", r[2].parse().unwrap(), hex(&r[3])), hex(&r[4]));
            }
            "init_track" => {
                tracks.insert(("init", r[2].parse().unwrap(), hex(&r[3])), hex(&r[4]));
            }
            _ => {}
        }
    }
    let solvers = mine.iter().filter(|r| r[0] == "solver").map(|r| [0, 1, 2].map(|k| u16::from_str_radix(&r[3 + k], 16).unwrap())).collect();
    Scenario {
        name: name.to_string(),
        guid,
        handles,
        lookups,
        assets,
        quat: [f(&q[3]), f(&q[4]), f(&q[5]), f(&q[6])],
        speeds: [f(&sp[3]), f(&sp[4]), f(&sp[5])],
        bones: BoneTable::new(hashes, values, hex(&sk[4])).unwrap(),
        words,
        tracks,
        solvers,
    }
}

/// Every modelled word of the node as `(label, node offset, mask, value)`.
fn modelled(n: &CivLandMovement, sc: &Scenario) -> Vec<(String, u32, u32, u32)> {
    let b = |x: f32| x.to_bits();
    let mut w: Vec<(String, u32, u32, u32)> = Vec::new();
    let mut put = |label: &str, off: u32, mask: u32, v: u32| w.push((label.to_string(), off, mask, v));
    put("guid", 0x2C, !0, n.guid);
    put("mode", 0x30, !0, n.mode as u32);
    put("band", 0x34, !0, n.band as u32);
    for (i, s) in n.samplers.iter().enumerate() {
        let base = 0x38 + 0x50 * i as u32;
        put(&format!("S{i}.time"), base + 0x30, !0, b(s.time));
        put(&format!("S{i}.rate"), base + 0x34, !0, b(s.rate));
        put(&format!("S{i}.inv_rate"), base + 0x38, !0, b(s.inv_rate));
        put(&format!("S{i}.flags"), base + 0x40, 0xFF, u32::from(s.flags));
        put(&format!("S{i}.owner"), base + 0x44, !0, s.owner);
        put(&format!("S{i}.handle"), base + 0x48, !0, s.handle);
        let asset = match &s.clip {
            None => 0,
            Some(c) => {
                let at = sc.assets.iter().position(|(h, a)| *h == c.hash && a.clip == *c).unwrap_or_else(|| panic!("{}: S{i} holds a clip no scripted asset has", sc.name));
                ASSET_BASE + ASSET_STRIDE * at as u32
            }
        };
        put(&format!("S{i}.asset"), base + 0x28, !0, asset);
    }
    put("blend.count", 0x1E4, 0xFF00, (n.blend.active().len() as u32) << 8);
    put("blend.single", 0x1E4, 0xFF_0000, n.blend.single().map_or(0xFF, |s| s as u32) << 16);
    put("srt.bone", 0x224, !0, n.global_srt.bone as u32);
    put("srt.yaw", 0x228, !0, b(n.global_srt.yaw));
    put("srt.lean", 0x22C, !0, b(n.global_srt.lean));
    put("srt.y", 0x230, !0, b(n.global_srt.y_offset));
    for k in 0..3 {
        put(&format!("srt.saved_t{k}"), 0x23C + 4 * k as u32, !0, b(n.global_srt.saved_translation[k]));
    }
    for k in 0..4 {
        put(&format!("srt.saved_r{k}"), 0x24C + 4 * k as u32, !0, b(n.global_srt.saved_rotation[k]));
    }
    let fp: &FootPlacement = &n.foot;
    put("fp.entity", 0x294, !0, fp.entity);
    put("fp.offset", 0x298, !0, b(fp.offset));
    put("fp.target", 0x29C, !0, b(fp.target));
    for k in 0..3 {
        put(&format!("fp.pos{k}"), 0x2A0 + 4 * k as u32, !0, b(fp.position[k]));
    }
    put("fp.stamp", 0x2AC, !0, fp.stamp);
    for k in 0..4 {
        put(&format!("fp.quat{k}"), 0x2B0 + 4 * k as u32, !0, b(fp.orientation[k]));
    }
    put("fp.started", 0x2C0, 0xFF, u32::from(fp.started));
    put("fp.enabled", 0x2C0, 0xFF00, u32::from(fp.enabled) << 8);
    put("heading", 0x2FC, !0, b(n.heading));
    for k in 0..3 {
        put(&format!("velocity{k}"), 0x300 + 4 * k as u32, !0, b(n.velocity[k]));
        put(&format!("direction{k}"), 0x30C + 4 * k as u32, !0, b(n.direction[k]));
    }
    put("relative_heading", 0x318, !0, b(n.relative_heading));
    put("move_heading", 0x31C, !0, b(n.move_heading));
    put("thr0", 0x320, !0, b(n.thresholds[0]));
    put("thr1", 0x324, !0, b(n.thresholds[1]));
    put("phase", 0x328, !0, b(n.phase));
    put("lean", 0x32C, !0, b(n.lean));
    put("lean_state", 0x330, !0, b(n.lean_state));
    put("lean_target", 0x334, !0, b(n.lean_target));
    put("lean_hold", 0x338, !0, b(n.lean_hold));
    put("initial_heading", 0x33C, !0, b(n.initial_heading));
    put("bound", 0x340, 0xFF, u32::from(n.bound));
    w
}

fn check(phase: &'static str, n: &CivLandMovement, sc: &Scenario) -> usize {
    let mut compared = 0;
    for (label, off, mask, got) in modelled(n, sc) {
        let want = sc.words[&(phase, off & !3)];
        assert_eq!(got & mask, want & mask, "{} {phase}: {label} (+0x{off:X}) got {got:08X} want {want:08X}", sc.name);
        compared += 1;
    }
    for (t, track) in n.blend.slots().iter().enumerate() {
        let t = t as u32;
        let want = |o: u32| sc.tracks[&(phase, t, o)];
        let b = |x: f32| x.to_bits();
        let got = [
            ("progress", 0x8, b(track.progress)),
            ("rate", 0xC, b(track.rate)),
            ("eased", 0x10, b(track.eased)),
            ("weight", 0x14, b(track.weight)),
            ("mask", 0x18, u32::from(track.mask.is_some())),
            ("flags", 0x1C, u32::from(track.flags) << 16),
        ];
        for (label, off, v) in got {
            let mask = if off == 0x1C { 0xFF_0000 } else { !0 };
            assert_eq!(v & mask, want(off) & mask, "{} {phase}: track {t} {label} got {v:08X} want {:08X}", sc.name, want(off));
            compared += 1;
        }
    }
    compared
}

#[test]
fn the_civilian_constructor_and_init_equal_the_exe() {
    let all = rows();
    let mut names: Vec<String> = Vec::new();
    for r in &all {
        if r[0] == "in" && !names.contains(&r[1]) {
            names.push(r[1].clone());
        }
    }
    assert_eq!(names.len(), 11);
    let mut compared = 0;
    let mut unbound = 0;
    for name in &names {
        let sc = scenario(&all, name);
        let mut node = CivLandMovement::new(OWNER).unwrap();
        compared += check("ctor", &node, &sc);
        let input = CivInit {
            guid: sc.guid,
            bones: &sc.bones,
            handles: sc.handles,
            lookups: sc.lookups,
            speeds: sc.speeds,
            transform: EntityTransform { position: [0.0; 3], stamp: 0, orientation: sc.quat },
        };
        node.init(&input, |hash| sc.assets.iter().find(|(h, _)| *h == hash).map(|(_, a)| a.clone()));
        compared += check("init", &node, &sc);
        let legs: Vec<[u16; 3]> = node.foot.leg_bones.to_vec();
        assert_eq!(legs, sc.solvers, "{name}: leg solver bones");
        compared += 6;
        unbound += usize::from(!node.bound);
    }
    assert_eq!(unbound, 3, "nohandle, noclip and badtype leave a sampler without a clip");
    assert_eq!(compared, 2244, "words compared");
}
