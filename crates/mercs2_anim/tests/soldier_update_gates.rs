//! Gate A12: `mercs2_anim::soldier::LandMovement::update` (Update `0x73CC40` and every handler it reaches) against the exe's
//! bytes run frame after frame in the notes emulator on the on-foot hero's soldier node of the clean-load and Mattias captures
//! ([`a12_soldier_update_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/a12_soldier_update_emu.py),
//! sha256 `22981653…fd975f000`). Tables `gate_data/a12/a12_clean.tsv` (sha256 `81f559a2…7bf68163`) and `a12_mattias.tsv`
//! (`b641b3b6…fa1e74ff`).
//!
//! Each case starts from the captured node, applies the generator's edits (stance bits, crouch, the actor's velocity and
//! heading, turned facings, the player byte, the fidget delay, a heavy aim track) and runs the port with the frame's reads as
//! the exe saw them. Per frame: the RTHuman record, the node's mode / band / sub-state, its 34 float words and 8 bytes, Hand
//! Fixup's input 1, GlobalSRT yaw / lean / offset, the game LCG, the seven aim tracks, the state machine posts and the fidget's
//! clip draws; after the last frame every track, blend and sampler. Bit for bit. Not compared: the clip-event queue (the
//! captured clips' events are not in the table) and Foot Placement's state (gated by A3 / A6).

use mercs2_anim::civ::StateEvent;
use mercs2_anim::foot_placement::EntityTransform;
use mercs2_anim::graph::{Blend, ClipEventQueue, Sampler, SamplerClip, Track};
use mercs2_anim::soldier::{LandMovement, BLENDS, SAMPLERS};
use mercs2_anim::soldier_update::{SoldierActor, SoldierFrame};
use mercs2_core::glam::Vec3;
use mercs2_core::random::Lcg;
use mercs2_core::RtHuman;

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn words(s: &str) -> Vec<u32> {
    s.split(',').map(hex).collect()
}

fn f(u: u32) -> f32 {
    f32::from_bits(u)
}

struct Gate {
    name: &'static str,
    rows: Vec<[String; 4]>,
}

impl Gate {
    fn load(name: &'static str) -> Gate {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("gate_data/a12/a12_{name}.tsv"));
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let rows = text
            .lines()
            .filter(|l| !l.starts_with('#') && !l.starts_with("kind\t"))
            .map(|l| {
                let v: Vec<&str> = l.split('\t').collect();
                assert_eq!(v.len(), 4, "{l}");
                [v[0].to_string(), v[1].to_string(), v[2].to_string(), v[3].to_string()]
            })
            .collect();
        Gate { name, rows }
    }

    fn get(&self, kind: &str, case: &str, a: &str) -> Option<&str> {
        self.rows.iter().find(|r| r[0] == kind && r[1] == case && r[2] == a).map(|r| r[3].as_str())
    }

    fn need(&self, kind: &str, case: &str, a: &str) -> &str {
        self.get(kind, case, a).unwrap_or_else(|| panic!("{}: no {kind} row {case} {a}", self.name))
    }

    fn all(&self, kind: &str, case: &str) -> Vec<&[String; 4]> {
        self.rows.iter().filter(|r| r[0] == kind && r[1] == case).collect()
    }

    fn cases(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for r in &self.rows {
            if r[0] == "node" && r[2] == "0" && !out.contains(&r[1]) {
                out.push(r[1].clone());
            }
        }
        out
    }

    fn frames(&self, case: &str) -> u32 {
        self.all("node", case).iter().map(|r| r[2].parse::<u32>().unwrap()).max().unwrap()
    }
}

/// The node of the case's frame 0, and the LCG then.
fn build(g: &Gate, case: &str) -> (LandMovement, Lcg) {
    let hero = words(g.need("hero", "-", "-"));
    let mut n = LandMovement::new(0).unwrap();
    n.guid = hero[0];
    let v = words(g.need("node", case, "0"));
    n.mode = v[0] as i32;
    n.band = v[1] as i32;
    n.idle_state = v[2] as i32;
    for i in 0..34 {
        n.f[i] = f(v[3 + i]);
    }
    for i in 0..8 {
        n.b[i] = v[37 + i] as u8;
    }
    n.hand_fixup.in1 = v[45];
    n.global_srt.yaw = f(v[46]);
    n.global_srt.lean = f(v[47]);
    n.global_srt.y_offset = f(v[48]);
    let lcg = Lcg { state: v[49] };

    let mut blends = Vec::new();
    for spec in &BLENDS {
        let mut slots = Vec::new();
        for i in 0..spec.sources.len() {
            let w = words(g.need("track", case, &format!("0.0x{:X}", spec.track_field + 4 * i as u32)));
            let mut t = Track::free();
            t.progress = f(w[0]);
            t.rate = f(w[1]);
            t.eased = f(w[2]);
            t.weight = f(w[3]);
            t.flags = w[4] as u8;
            t.source = if w[5] == 0 { None } else { Some(w[5]) };
            slots.push(t);
        }
        let (count, single, active) = blend_row(g.need("blend", case, &format!("0.0x{:X}", spec.offset)));
        assert_eq!(active.len(), count, "{case} blend 0x{:X}", spec.offset);
        let single = if single == 0xFF { None } else { Some(single as usize) };
        blends.push(Blend::from_state(slots, active, single, 0).unwrap());
    }
    n.blends = blends;

    let mut samplers = Vec::new();
    for off in SAMPLERS {
        let c = words(g.need("clip", "-", &format!("0x{off:X}")));
        let s = words(g.need("smp", case, &format!("0.0x{off:X}")));
        let mut sm = Sampler::new();
        sm.clip = if c[0] == 0 {
            None
        } else {
            Some(SamplerClip { hash: c[0], duration: f(c[1]), root_speed: f(c[2]), events: Vec::new(), track_bones: Vec::new() })
        };
        sm.owner = c[3];
        sm.handle = c[4];
        sm.time = f(s[0]);
        sm.rate = f(s[1]);
        sm.inv_rate = f(s[2]);
        sm.flags = s[3] as u8;
        samplers.push(sm);
    }
    n.samplers = samplers;
    (n, lcg)
}

fn blend_row(s: &str) -> (usize, u32, Vec<usize>) {
    let v: Vec<&str> = s.split(',').collect();
    let active = if v[2].is_empty() { Vec::new() } else { v[2].split(' ').map(|x| x.parse().unwrap()).collect() };
    (v[0].parse().unwrap(), v[1].parse().unwrap(), active)
}

fn rt_of(w: &[u32]) -> RtHuman {
    RtHuman {
        facing: Vec3::new(f(w[0]), f(w[1]), f(w[2])),
        facing_0c: Vec3::new(f(w[3]), f(w[4]), f(w[5])),
        words_18: [f(w[6]), f(w[7]), f(w[8]), f(w[9]), f(w[10]), f(w[11]), f(w[12]), f(w[13]), f(w[14])],
        flags_3c: w[15] as u16,
        flags_3e: (w[15] >> 16) as u16,
        words_40: [w[16], w[17]],
    }
}

fn rt_words(rt: &RtHuman) -> Vec<u32> {
    let mut w = vec![
        rt.facing.x.to_bits(),
        rt.facing.y.to_bits(),
        rt.facing.z.to_bits(),
        rt.facing_0c.x.to_bits(),
        rt.facing_0c.y.to_bits(),
        rt.facing_0c.z.to_bits(),
    ];
    w.extend(rt.words_18.iter().map(|x| x.to_bits()));
    w.push(u32::from(rt.flags_3c) | (u32::from(rt.flags_3e) << 16));
    w.extend(rt.words_40);
    w
}

fn node_words(n: &LandMovement, lcg: &Lcg) -> Vec<u32> {
    let mut v = vec![n.mode as u32, n.band as u32, n.idle_state as u32];
    v.extend(n.f.iter().map(|x| x.to_bits()));
    v.extend(n.b.iter().map(|&x| u32::from(x)));
    v.extend([n.hand_fixup.in1, n.global_srt.yaw.to_bits(), n.global_srt.lean.to_bits(), n.global_srt.y_offset.to_bits(), lcg.state]);
    v
}

const AIM_WORDS: [u32; 7] = [0x11A0, 0x11A4, 0x11A8, 0x11AC, 0x11B0, 0x11B4, 0x1048];

fn track_words(t: &Track) -> Vec<u32> {
    vec![t.progress.to_bits(), t.rate.to_bits(), t.eased.to_bits(), t.weight.to_bits(), u32::from(t.flags)]
}

fn node_field_name(i: usize) -> String {
    match i {
        0 => "+0x30".into(),
        1 => "+0x34".into(),
        2 => "+0x38".into(),
        3..=36 => format!("+0x{:X}", 0x1564 + 4 * (i - 3)),
        37..=44 => format!("byte +0x{:X}", 0x15EC + (i - 37)),
        45 => "Hand Fixup input 1".into(),
        46 => "GlobalSRT yaw".into(),
        47 => "GlobalSRT lean".into(),
        48 => "GlobalSRT offset".into(),
        _ => "LCG".into(),
    }
}

/// What a case's run saw, per frame: the RTHuman record after, the MoveAim aim track `+0x11A8` and `+0x11AC` after, and the
/// aiming byte after (for the negative controls).
struct Run {
    rt_after: Vec<RtHuman>,
    t11a8: Vec<(f32, f32)>,
    t11ac: Vec<(f32, f32)>,
    aiming: Vec<bool>,
}

/// One case: build, run every frame, compare; the mismatches as text.
fn run_case(g: &Gate, case: &str, errors: &mut Vec<String>) -> Run {
    let (mut n, mut lcg) = build(g, case);
    let mut out = Run { rt_after: Vec::new(), t11a8: Vec::new(), t11ac: Vec::new(), aiming: Vec::new() };
    for fr in 1..=g.frames(case) {
        let a = fr.to_string();
        for e in g.all("edit", case).into_iter().filter(|r| r[2] == a) {
            let v: Vec<&str> = e[3].split(',').collect();
            match v[0] {
                "node8" => n.b[(hex(v[1]) - 0x15EC) as usize] = hex(v[2]) as u8,
                "node32" => n.f[((hex(v[1]) - 0x1564) / 4) as usize] = f(hex(v[2])),
                "trackw" => {
                    let w = hex(v[1]);
                    let (b, s) = BLENDS
                        .iter()
                        .enumerate()
                        .find_map(|(b, spec)| (0..spec.sources.len()).find(|&i| spec.track_field + 4 * i as u32 == w).map(|i| (b, i)))
                        .unwrap();
                    n.blends[b].slots_mut()[s].weight = f(hex(v[2]));
                }
                "rt3c" | "move" | "turn" => {}
                k => panic!("edit kind {k}"),
            }
        }
        let inp = words(g.need("in", case, &a));
        let mut rt = rt_of(&words(g.need("rtin", case, &a)));
        let frame = SoldierFrame {
            relation_hash: inp[1],
            actor: Some(SoldierActor {
                velocity: [f(inp[2]), f(inp[3]), f(inp[4])],
                surface: [f(inp[5]), f(inp[6]), f(inp[7])],
                heading: [f(inp[8]), f(inp[9]), f(inp[10])],
                w184: inp[11],
            }),
            transform: EntityTransform { position: [0.0; 3], stamp: 0, orientation: [f(inp[12]), f(inp[13]), f(inp[14]), f(inp[15])] },
            foot_selected: false,
        };
        let mut queue = ClipEventQueue::new();
        let res = match n.update(f(inp[0]), &frame, &mut rt, &mut lcg, &mut queue) {
            Ok(r) => r,
            Err(e) => {
                errors.push(format!("{} {case} frame {fr}: {e}", g.name));
                return out;
            }
        };
        let want_rt = words(g.need("rt", case, &a));
        let got_rt = rt_words(&rt);
        for (i, (x, y)) in got_rt.iter().zip(&want_rt).enumerate() {
            if x != y {
                errors.push(format!("{} {case} frame {fr}: RTHuman +0x{:X} 0x{x:08X}, exe 0x{y:08X}", g.name, 4 * i));
            }
        }
        let want = words(g.need("node", case, &a));
        let got = node_words(&n, &lcg);
        for (i, (x, y)) in got.iter().zip(&want).enumerate() {
            if x != y {
                errors.push(format!("{} {case} frame {fr}: {} 0x{x:08X} ({}), exe 0x{y:08X} ({})", g.name, node_field_name(i), f(*x), f(*y)));
            }
        }
        let want_aim = words(g.need("aim", case, &a));
        for (k, w) in AIM_WORDS.iter().enumerate() {
            let got = track_words(n.track_of(*w).unwrap());
            if got[..] != want_aim[5 * k..5 * k + 5] {
                errors.push(format!("{} {case} frame {fr}: track +0x{w:X} {got:08X?}, exe {:08X?}", g.name, &want_aim[5 * k..5 * k + 5]));
            }
        }
        let calls: Vec<String> = g.all("call", case).into_iter().filter(|r| r[2].split('.').next() == Some(a.as_str())).map(|r| r[3].clone()).collect();
        let want_posts: Vec<StateEvent> = calls
            .iter()
            .filter(|c| c.starts_with("post_423D10,"))
            .map(|c| {
                let w = words(&c["post_423D10,".len()..]);
                StateEvent { guid: w[0], event: w[1], argument: w[2] }
            })
            .collect();
        let want_redraws: Vec<u32> = calls.iter().filter(|c| c.starts_with("redraw_7440C0,")).map(|c| words(&c["redraw_7440C0,".len()..])[0]).collect();
        if res.events != want_posts {
            errors.push(format!("{} {case} frame {fr}: posts {:?}, exe {want_posts:?}", g.name, res.events));
        }
        if res.redraws != want_redraws {
            errors.push(format!("{} {case} frame {fr}: fidget draws {:X?}, exe {want_redraws:X?}", g.name, res.redraws));
        }
        let t = n.track_of(0x11A8).unwrap();
        out.t11a8.push((t.weight, t.eased));
        let t = n.track_of(0x11AC).unwrap();
        out.t11ac.push((t.weight, t.eased));
        out.aiming.push(n.b[0] != 0);
        out.rt_after.push(rt);
    }
    let last = format!("{}", g.frames(case));
    for (bi, spec) in BLENDS.iter().enumerate() {
        for i in 0..spec.sources.len() {
            let w = spec.track_field + 4 * i as u32;
            let want = words(g.need("track", case, &format!("{last}.0x{w:X}")));
            let t = &n.blends[bi].slots()[i];
            let mut got = track_words(t);
            got.push(t.source.unwrap_or(0));
            if got != want {
                errors.push(format!("{} {case} last frame: track +0x{w:X} {got:08X?}, exe {want:08X?}", g.name));
            }
        }
        let (count, single, active) = blend_row(g.need("blend", case, &format!("{last}.0x{:X}", spec.offset)));
        let b = &n.blends[bi];
        let got_single = b.single().map_or(0xFF, |s| s as u32);
        if b.active() != active.as_slice() || count != active.len() || got_single != single {
            errors.push(format!("{} {case} last frame: blend 0x{:X} active {:?} single {got_single}, exe {active:?} single {single}", g.name, spec.offset, b.active()));
        }
    }
    for (si, off) in SAMPLERS.iter().enumerate() {
        let want = words(g.need("smp", case, &format!("{last}.0x{off:X}")));
        let s = &n.samplers[si];
        let got = vec![s.time.to_bits(), s.rate.to_bits(), s.inv_rate.to_bits(), u32::from(s.flags), s.clip.as_ref().map_or(0, |c| c.hash)];
        if got != want {
            errors.push(format!("{} {case} last frame: sampler +0x{off:X} {got:08X?}, exe {want:08X?}", g.name));
        }
    }
    out
}

fn gate(name: &'static str) {
    let g = Gate::load(name);
    let cases = g.cases();
    assert_eq!(cases.len(), 17, "{name}: cases {cases:?}");
    let mut errors = Vec::new();
    let mut runs = std::collections::HashMap::new();
    for case in &cases {
        runs.insert(case.clone(), run_case(&g, case, &mut errors));
    }
    assert!(errors.is_empty(), "{} mismatches, first {:#?}", errors.len(), &errors[..errors.len().min(40)]);

    // The aim bit is set in the frame after the aim track's eased weight reaches 1.0 (the test at 0x74053C runs before the
    // node's graph update) and stays; aim state 1 never sets it; dropping aim state 2 clears it (0x740560).
    let bit = |case: &str| runs[case].rt_after.iter().map(|r| r.flags_3c & 0x20 != 0).collect::<Vec<bool>>();
    let aim2 = bit("aim2");
    let first = aim2.iter().position(|&b| b).expect("aim2 sets the bit");
    assert!(aim2[first..].iter().all(|&b| b), "{name} aim2: the bit stays once set");
    assert_eq!(runs["aim2"].t11a8[first - 1], (1.0, 1.0), "{name} aim2: the frame before the bit, the aim track ends at weight 1, eased 1");
    assert!(runs["aim2"].t11a8[first - 2].1 < 1.0, "{name} aim2: two frames before, the track was still fading in");
    assert!(bit("aim1").iter().all(|&b| !b), "{name} aim1: stance 1 never sets the bit");
    let drop = bit("aim2_drop");
    assert!(drop[9] && !drop[10] && !drop[12], "{name} aim2_drop: set before the drop at frame 11, clear from it ({drop:?})");
    // Stance 2 becoming 1 keeps the bit: 0x740560 clears it (0x7405C2), then 0x740130 sets it again in the same Update
    // (0x74054E): the +0x11A8 track's fade-out has not run yet (weight · eased still 1.0) and stance 1 still aims. Later
    // frames do not set it, and nothing in the node clears it.
    let to1 = bit("aim2_to_1");
    assert!(to1[6..].iter().all(|&b| b), "{name} aim2_to_1: the bit set in stance 2 stays through stance 1 ({to1:?})");
    let t = &runs["aim2_to_1"].t11a8;
    assert!(t[9] == (1.0, 1.0) && t[10].1 < 1.0, "{name} aim2_to_1: full before frame 11, fading out from it ({t:?})");
    // Stance 1 then 0 (frame 14): the aim leave of state 1 is 0x7406F0, which does not touch the bit, and the setter no
    // longer runs (+0x15EC 0): the bit stays set with no aim.
    let to0 = bit("aim2_to_1_to_0");
    assert!(to0[6..].iter().all(|&b| b) && !runs["aim2_to_1_to_0"].aiming[13], "{name} aim2_to_1_to_0: the bit outlives the aim ({to0:?})");

    // Negative control 1 (`>=` for `==` at 0x74053C): the heavy track's weight · eased passes 1.0 while aiming in some frame
    // the exe leaves the bit clear, so a `>=` test would set it.
    let heavy = &runs["aim2_heavy"];
    let over = (0..heavy.t11a8.len()).find(|&i| heavy.aiming[i] && heavy.t11a8[i].0 * heavy.t11a8[i].1 > 1.0 && heavy.rt_after.get(i + 1).is_some_and(|r| r.flags_3c & 0x20 == 0));
    assert!(over.is_some(), "{name} aim2_heavy: no frame tells == from >= ({:?})", heavy.t11a8);
    assert!(bit("aim2_heavy").iter().all(|&b| !b), "{name} aim2_heavy: an exact 1.0 is never reached, the bit stays clear");

    // Negative control 2 (the setter on stance 1's track +0x11AC): stance 1's track reaches weight · eased 1.0 while aiming,
    // and the exe's bit stays clear the frame after.
    let a1 = &runs["aim1"];
    let wrong = (0..a1.t11ac.len()).find(|&i| a1.aiming[i] && a1.t11ac[i].0 * a1.t11ac[i].1 == 1.0 && a1.rt_after.get(i + 1).is_some_and(|r| r.flags_3c & 0x20 == 0));
    assert!(wrong.is_some(), "{name} aim1: no frame tells +0x11A8 from +0x11AC ({:?})", a1.t11ac);
}

#[test]
fn soldier_update_matches_the_exe_on_the_clean_load_hero() {
    gate("clean");
}

#[test]
fn soldier_update_matches_the_exe_on_the_mattias_hero() {
    gate("mattias");
}
