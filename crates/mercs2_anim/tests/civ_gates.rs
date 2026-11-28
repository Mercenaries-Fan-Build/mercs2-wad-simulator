//! Gate A1b-2: `mercs2_anim::civ` against the exe's civilian stance node Update `0x739630` run in the notes emulator
//! ([`a1b_civ_update_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/a1b_civ_update_emu.py))
//! over the four live civilians of `20261021_chris-jacobs-mid-mission.dmp`.
//!
//! Tables in `gate_data/a1b/`, numbers only (floats as f32 bit patterns):
//! - `a1b_civ_init_mid_mission.tsv`: each civilian's node at the capture (fields, tracks, samplers with their clip events, foot placement).
//! - `a1b_civ_update_mid_mission.tsv`: five scripted 50-frame scenarios per civilian (walk, turn, stop and go, band edges, degenerate inputs):
//!   the inputs of each frame and every state word the update writes, the state events it posts and the clip events it queues.

use mercs2_anim::civ::{CivFrame, CivLandMovement, StateEvent};
use mercs2_anim::foot_placement::{EntityTransform, FootPlacement};
use mercs2_anim::graph::{Blend, ClipEvent, ClipEventQueue, GlobalSrt, Sampler, SamplerClip, Track};
use std::collections::HashMap;

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn f(s: &str) -> f32 {
    f32::from_bits(hex(s))
}

fn lines(name: &str) -> Vec<Vec<String>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/a1b").join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).skip(1).map(|l| l.split('\t').map(str::to_string).collect()).collect()
}

/// The node of `key` as the capture holds it.
fn node_of(key: &str, init: &[Vec<String>]) -> CivLandMovement {
    let mine: Vec<&Vec<String>> = init.iter().filter(|r| r[1] == key).collect();
    let field = |off: &str| -> u32 {
        let r = mine.iter().find(|r| r[0] == "node" && r[2] == off).unwrap_or_else(|| panic!("{key}: no node word {off}"));
        hex(&r[3])
    };
    let mut slots = Vec::new();
    for r in mine.iter().filter(|r| r[0] == "track") {
        assert_eq!(hex(&r[8]), 0, "{key}: a track carries a mask");
        slots.push(Track {
            source: None,
            progress: f(&r[3]),
            rate: f(&r[4]),
            eased: f(&r[5]),
            weight: f(&r[6]),
            mask: None,
            flags: u8::from_str_radix(&r[7], 16).unwrap(),
            owner: 0,
        });
    }
    let owner = hex(&mine.iter().find(|r| r[0] == "owner").unwrap()[2]);
    let blend_row = mine.iter().find(|r| r[0] == "blend").unwrap();
    assert_eq!(blend_row[2], "4");
    let single = match u8::from_str_radix(&blend_row[3], 16).unwrap_or_else(|_| blend_row[3].parse().unwrap()) {
        0xFF => None,
        n => Some(usize::from(n)),
    };
    let blend = Blend::from_state(slots, vec![0, 1, 2, 3], single, owner).unwrap();
    let mut samplers = Vec::new();
    for r in mine.iter().filter(|r| r[0] == "samp") {
        let i: usize = r[2].parse().unwrap();
        let count: usize = r[10].parse().unwrap();
        let events: Vec<ClipEvent> = mine
            .iter()
            .filter(|e| e[0] == "ev" && e[2] == r[2])
            .map(|e| ClipEvent { time: f(&e[4]), a: hex(&e[5]), b: hex(&e[6]) })
            .collect();
        assert_eq!(events.len(), count, "{key} sampler {i}");
        samplers.push(Sampler {
            clip: Some(SamplerClip { hash: hex(&r[9]), duration: f(&r[7]), root_speed: f(&r[8]), events, track_bones: Vec::new() }),
            time: f(&r[3]),
            rate: f(&r[4]),
            inv_rate: f(&r[5]),
            flags: u8::from_str_radix(&r[6], 16).unwrap(),
            owner: hex(&r[11]),
            handle: 0,
            bones: None,
            track_map: Vec::new(),
        });
    }
    let fp = |off: &str| hex(&mine.iter().find(|r| r[0] == "fp" && r[2] == off).unwrap()[3]);
    let foot = FootPlacement {
        entity: owner,
        offset: f32::from_bits(fp("3C")),
        target: f32::from_bits(fp("40")),
        position: [f32::from_bits(fp("44")), f32::from_bits(fp("48")), f32::from_bits(fp("4C"))],
        stamp: fp("50"),
        orientation: [f32::from_bits(fp("54")), f32::from_bits(fp("58")), f32::from_bits(fp("5C")), f32::from_bits(fp("60"))],
        started: fp("64") != 0,
        enabled: fp("65") != 0,
        leg_bones: [[0; 3]; 2],
    };
    let g = |off: &str| f32::from_bits(field(off));
    let mut srt = GlobalSrt::new(0);
    srt.yaw = g("228");
    srt.lean = g("22C");
    srt.y_offset = g("230");
    CivLandMovement {
        guid: owner,
        mode: field("30") as i32,
        band: field("34") as i32,
        samplers: samplers.try_into().unwrap_or_else(|_| panic!("{key}: four samplers")),
        blend,
        global_srt: srt,
        foot,
        heading: g("2FC"),
        velocity: [g("300"), g("304"), g("308")],
        direction: [g("30C"), g("310"), g("314")],
        relative_heading: g("318"),
        move_heading: g("31C"),
        thresholds: [g("320"), g("324")],
        phase: g("328"),
        lean: g("32C"),
        lean_state: g("330"),
        lean_target: g("334"),
        lean_hold: g("338"),
        initial_heading: g("33C"),
        bound: field("340") & 0xFF != 0,
    }
}

/// The state words in the order of the generator's `state()`.
fn state_words(n: &CivLandMovement) -> Vec<u32> {
    let b = |x: f32| x.to_bits();
    let mut w = vec![
        n.mode as u32,
        n.band as u32,
        b(n.global_srt.yaw),
        b(n.global_srt.lean),
        b(n.global_srt.y_offset),
        b(n.heading),
        b(n.velocity[0]),
        b(n.velocity[1]),
        b(n.velocity[2]),
        b(n.direction[0]),
        b(n.direction[1]),
        b(n.direction[2]),
        b(n.relative_heading),
        b(n.move_heading),
        b(n.thresholds[0]),
        b(n.thresholds[1]),
        b(n.phase),
        b(n.lean),
        b(n.lean_state),
        b(n.lean_target),
        b(n.lean_hold),
        b(n.initial_heading),
    ];
    for t in &n.blend.slots()[..4] {
        w.extend([b(t.progress), b(t.rate), b(t.eased), b(t.weight), u32::from(t.flags)]);
    }
    w.push(n.blend.active().len() as u32);
    w.push(n.blend.single().map_or(0xFF, |s| s as u32));
    for s in &n.samplers {
        w.extend([b(s.time), u32::from(s.flags)]);
    }
    let fp = &n.foot;
    w.extend([b(fp.offset), b(fp.target), b(fp.position[0]), b(fp.position[1]), b(fp.position[2]), fp.stamp]);
    w.extend(fp.orientation.iter().map(|x| b(*x)));
    w.push(u32::from(fp.started));
    w.push(u32::from(fp.enabled));
    w
}

const STATE_NAMES: [&str; 64] = [
    "+0x30", "+0x34", "+0x228", "+0x22C", "+0x230", "+0x2FC", "+0x300", "+0x304", "+0x308", "+0x30C", "+0x310", "+0x314", "+0x318", "+0x31C", "+0x320",
    "+0x324", "+0x328", "+0x32C", "+0x330", "+0x334", "+0x338", "+0x33C", "T0.p", "T0.rate", "T0.e", "T0.w", "T0.flags", "T1.p", "T1.rate", "T1.e", "T1.w",
    "T1.flags", "T2.p", "T2.rate", "T2.e", "T2.w", "T2.flags", "T3.p", "T3.rate", "T3.e", "T3.w", "T3.flags", "blend.count", "blend.single", "S0.time",
    "S0.flags", "S1.time", "S1.flags", "S2.time", "S2.flags", "S3.time", "S3.flags", "FP.+0x3C", "FP.+0x40", "FP.+0x44", "FP.+0x48", "FP.+0x4C", "FP.+0x50",
    "FP.+0x54", "FP.+0x58", "FP.+0x5C", "FP.+0x60", "FP.+0x64", "FP.+0x65",
];

#[test]
fn the_civilian_update_equals_the_exe() {
    let init = lines("a1b_civ_init_mid_mission.tsv");
    let frames = lines("a1b_civ_update_mid_mission.tsv");
    assert_eq!(frames.len(), 1000);
    let mut nodes: HashMap<(String, String), CivLandMovement> = HashMap::new();
    let mut queued = 0usize;
    let mut posted = 0usize;
    for (n, r) in frames.iter().enumerate() {
        let node = nodes.entry((r[0].clone(), r[1].clone())).or_insert_with(|| node_of(&r[0], &init));
        let v3 = |i: usize| [f(&r[i]), f(&r[i + 1]), f(&r[i + 2])];
        let frame = CivFrame {
            facing: [f(&r[4]), f(&r[5])],
            actor_velocity: v3(6),
            surface_velocity: v3(9),
            heading: v3(12),
            foot_selected: r[15] == "1",
            transform: EntityTransform { position: v3(16), stamp: hex(&r[23]), orientation: [f(&r[19]), f(&r[20]), f(&r[21]), f(&r[22])] },
        };
        let mut queue = ClipEventQueue::new();
        let mut events: Vec<StateEvent> = Vec::new();
        node.update(f(&r[3]), &frame, &mut queue, &mut events).unwrap_or_else(|e| panic!("row {n}: {e}"));
        let mut want: Vec<u32> = r[24].split(',').map(hex).collect();
        // the generator also reads the byte flag at +0x340 (the init success bit), which the update never writes
        want.remove(22);
        let got = state_words(node);
        assert_eq!(got.len(), want.len());
        assert_eq!(got.len(), STATE_NAMES.len());
        for (i, (g, w)) in got.iter().zip(&want).enumerate() {
            assert_eq!(g, w, "row {n} ({} {} frame {}): {} got {g:08X} want {w:08X}", r[0], r[1], r[2], STATE_NAMES[i]);
        }
        let want_events: Vec<(u32, u32, u32)> =
            if r[25] == "-" { Vec::new() } else { r[25].split(';').map(|e| { let p: Vec<u32> = e.split(',').map(hex).collect(); (p[0], p[1], p[2]) }).collect() };
        let got_events: Vec<(u32, u32, u32)> = events.iter().map(|e| (e.guid, e.event, e.argument)).collect();
        assert_eq!(got_events, want_events, "row {n}: state events");
        posted += got_events.len();
        let want_queue: Vec<(u32, u32, u32)> =
            if r[26] == "-" { Vec::new() } else { r[26].split(';').map(|e| { let p: Vec<u32> = e.split(',').map(hex).collect(); (p[0], p[1], p[2]) }).collect() };
        let got_queue: Vec<(u32, u32, u32)> = queue.entries().iter().map(|e| (e.guid, e.a, e.b)).collect();
        assert_eq!(got_queue, want_queue, "row {n}: clip events");
        queued += got_queue.len();
    }
    assert!(posted > 0, "no scenario left the stationary mode");
    assert!(queued > 0, "no scenario queued a clip event");
}
