//! Gate A4: `CivLandMovement::evaluate` against the exe's civilian stance node Evaluate `0x738A10` (Result `0x738980` → Foot
//! Placement `0x744560` → GlobalSRT Fixup `0x744120` → Blend `0x736EC0` → Sampler `0x745200` / `0x745900`) run in the notes
//! emulator ([`a4_civ_evaluate_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/a4_civ_evaluate_emu.py))
//! over the four live civilians of `20261021_chris-jacobs-mid-mission.dmp`, five cases each (the capture's state, two- and
//! four-track blends with a yaw and a lean, the single-track pass-through, and the track-less bone modes with an unbound sampler).
//!
//! Havok `sampleTracks` is the seam: the generator hooks it and records each call (the sampler, its time, the transforms it
//! returned); the port's `sample_tracks` replays them and has to ask for the same calls in the same order. The node is built by
//! the constructor (so each track's source is the constructor's wiring) with the case's tracks, samplers and root fixup on top.
//!
//! Table in `gate_data/a4/a4_civ_evaluate_mid_mission.tsv`, numbers only (floats as f32 bit patterns).

use mercs2_anim::civ::CivLandMovement;
use mercs2_anim::graph::{Blend, BonePose, GlobalSrt, Sampler, SamplerClip, SamplerReference};
use std::collections::HashMap;

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn words(s: &str) -> Vec<u32> {
    if s.is_empty() {
        Vec::new()
    } else {
        s.split(',').map(hex).collect()
    }
}

fn pose(w: &[u32]) -> BonePose {
    assert_eq!(w.len(), 12);
    let v = |o: usize| [f32::from_bits(w[o]), f32::from_bits(w[o + 1]), f32::from_bits(w[o + 2]), f32::from_bits(w[o + 3])];
    BonePose { translation: v(0), rotation: v(4), scale: v(8) }
}

fn bits(p: &BonePose) -> Vec<u32> {
    p.translation.iter().chain(&p.rotation).chain(&p.scale).map(|x| x.to_bits()).collect()
}

struct Row {
    kind: String,
    key: String,
    case: String,
    a: String,
    b: String,
}

fn rows() -> Vec<Row> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/a4/a4_civ_evaluate_mid_mission.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .skip(1)
        .map(|l| {
            let c: Vec<&str> = l.split('\t').collect();
            assert_eq!(c.len(), 5, "{l}");
            Row { kind: c[0].into(), key: c[1].into(), case: c[2].into(), a: c[3].into(), b: c[4].into() }
        })
        .collect()
}

struct Skeleton {
    hashes: Vec<u32>,
    reference: Vec<BonePose>,
}

#[test]
fn the_civilian_evaluate_equals_the_exe() {
    let rows = rows();
    let mut skels: HashMap<String, Skeleton> = HashMap::new();
    for r in rows.iter().filter(|r| r.kind == "skel") {
        let hashes = words(&r.b);
        assert_eq!(hashes.len(), r.case.parse::<usize>().unwrap());
        skels.insert(r.key.clone(), Skeleton { hashes, reference: Vec::new() });
    }
    for r in rows.iter().filter(|r| r.kind == "ref") {
        let s = skels.get_mut(&r.key).unwrap();
        assert_eq!(r.case.parse::<usize>().unwrap(), s.reference.len());
        s.reference.push(pose(&words(&r.b)));
    }
    let mut order: Vec<(String, String)> = Vec::new();
    let mut cases: HashMap<(String, String), Vec<&Row>> = HashMap::new();
    for r in rows.iter().filter(|r| r.kind != "skel" && r.kind != "ref") {
        let k = (r.key.clone(), r.case.clone());
        if !cases.contains_key(&k) {
            order.push(k.clone());
        }
        cases.entry(k).or_default().push(r);
    }
    assert_eq!(order.len(), 20, "four civilians, five cases each");
    let (mut single_cases, mut blended_cases, mut unbound_cases, mut calls_total) = (0, 0, 0, 0);
    for (key, case) in &order {
        let rs = &cases[&(key.clone(), case.clone())];
        let one = |kind: &str| -> &Row {
            let mut it = rs.iter().filter(|r| r.kind == kind);
            let r = it.next().unwrap_or_else(|| panic!("{key} {case}: no {kind} row"));
            assert!(it.next().is_none(), "{key} {case}: two {kind} rows");
            r
        };
        let indexed = |kind: &str| -> Vec<&Row> {
            let v: Vec<&Row> = rs.iter().filter(|r| r.kind == kind).copied().collect();
            for (i, r) in v.iter().enumerate() {
                assert_eq!(r.a.parse::<usize>().unwrap(), i, "{key} {case}: {kind} rows out of order");
            }
            v
        };
        let civ = one("civ");
        let skel = &skels[&civ.a];
        let guid = hex(&civ.b);
        let mut node = CivLandMovement::new(guid).unwrap();
        node.guid = guid;

        // the tracks over the constructor's slots (each keeps the source the constructor wired)
        let mut slots = node.blend.slots().to_vec();
        let trows = indexed("track");
        assert_eq!(trows.len(), 4);
        for (t, r) in slots.iter_mut().zip(&trows) {
            let w = words(&r.b);
            t.progress = f32::from_bits(w[0]);
            t.rate = f32::from_bits(w[1]);
            t.eased = f32::from_bits(w[2]);
            t.weight = f32::from_bits(w[3]);
            t.flags = w[4] as u8;
            t.owner = guid;
        }
        let blend = one("blend");
        let active: Vec<usize> = blend.a.split(',').map(|s| s.parse().unwrap()).collect();
        let single = match hex(&blend.b) {
            0xFF => None,
            n => Some(n as usize),
        };
        node.blend = Blend::from_state(slots, active, single, guid).unwrap();
        if single.is_some() {
            single_cases += 1;
        } else {
            blended_cases += 1;
        }

        for (s, r) in node.samplers.iter_mut().zip(indexed("samp")) {
            let (head, track_bones) = r.b.split_once(';').unwrap();
            // bound and the track count are decimal, the rest hex
            let w = words(head);
            let count: usize = head.rsplit(',').next().unwrap().parse().unwrap();
            *s = Sampler::new();
            s.time = f32::from_bits(w[3]);
            s.flags = w[4] as u8;
            s.owner = guid;
            if w[0] == 1 {
                let track_bones = words(track_bones);
                assert_eq!(track_bones.len(), count);
                s.clip = Some(SamplerClip { hash: w[1], duration: f32::from_bits(w[2]), root_speed: 0.0, events: Vec::new(), track_bones });
            } else {
                unbound_cases += 1;
            }
        }

        let srt = words(&one("srt").b);
        node.global_srt = GlobalSrt::new(srt[0] as usize);
        node.global_srt.yaw = f32::from_bits(srt[1]);
        node.global_srt.lean = f32::from_bits(srt[2]);
        node.global_srt.y_offset = f32::from_bits(srt[3]);

        let fp = words(&one("fp").b);
        node.foot.started = fp[0] != 0;
        node.foot.enabled = fp[2] != 0;

        // the recorded sampleTracks calls, replayed in order
        let mut calls: Vec<(usize, u32, Vec<BonePose>)> = Vec::new();
        for r in indexed("call") {
            let (head, tr) = r.b.split_once(';').unwrap();
            let h = words(head);
            let tw = words(tr);
            assert_eq!(tw.len() % 12, 0);
            calls.push((h[0] as usize, h[1], tw.chunks(12).map(pose).collect()));
        }
        calls_total += calls.len();
        let mut next = calls.into_iter();
        let reference = SamplerReference { bone_hashes: &skel.hashes, pose: &skel.reference };
        let out = node
            .evaluate(&reference, |i, t| {
                let (ci, ct, tr) = next.next().ok_or_else(|| format!("sampleTracks({i}, {:08X}) the exe never made", t.to_bits()))?;
                assert_eq!((i, t.to_bits()), (ci, ct), "{key} {case}: sampleTracks call");
                Ok(tr)
            })
            .unwrap_or_else(|e| panic!("{key} {case}: {e}"));
        assert!(next.next().is_none(), "{key} {case}: the exe made more sampleTracks calls");

        let want_out: Vec<&Row> = rs.iter().filter(|r| r.kind == "out").copied().collect();
        assert_eq!(out.len(), want_out.len(), "{key} {case}: bones");
        for (b, (got, r)) in out.iter().zip(&want_out).enumerate() {
            assert_eq!(r.a.parse::<usize>().unwrap(), b);
            assert_eq!(bits(got), words(&r.b), "{key} {case}: bone {b}");
        }

        let saved = words(&one("saved").b);
        let g = &node.global_srt;
        let got_saved: Vec<u32> = g.saved_translation.iter().chain(&g.saved_rotation).map(|x| x.to_bits()).collect();
        assert_eq!(got_saved, saved, "{key} {case}: GlobalSRT saved transform");
        assert_eq!(u32::from(node.foot.started), fp[1], "{key} {case}: Foot Placement +0x64");

        let maps: HashMap<usize, Vec<u16>> = rs
            .iter()
            .filter(|r| r.kind == "map")
            .map(|r| (r.a.parse().unwrap(), r.b.split(',').map(|x| u16::from_str_radix(x, 16).unwrap()).collect()))
            .collect();
        for (i, s) in node.samplers.iter().enumerate() {
            match maps.get(&i) {
                Some(m) => assert_eq!(&s.track_map, m, "{key} {case}: sampler S{i} map"),
                None => assert!(s.track_map.is_empty(), "{key} {case}: sampler S{i} built a map the exe did not"),
            }
        }
    }
    assert!(single_cases > 0 && blended_cases > 0 && unbound_cases > 0, "{single_cases} single, {blended_cases} blended, {unbound_cases} unbound");
    assert!(calls_total > 0);
}
