//! Gate A1a: `mercs2_anim::graph` against the exe's own code run in the notes emulator
//! ([`a1a_graph_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/a1a_graph_emu.py)).
//!
//! Tables in `gate_data/a1a/`, numbers only (floats as f32 bit patterns):
//! - `a1a_rate_draw_constructed.tsv`: `FUN_00743950` on 5 ranges x 4 guids x 5 clips.
//! - `a1a_sampler_advance_constructed.tsv` + `a1a_sampler_event_sets.tsv`: sampler Advance `0x745680` with
//!   the event window `0x67AF20` and the queue push `0x67BE70`.
//! - `a1a_blend_constructed.tsv`: Blend Update `0x7386A0`, fades `0x738360` / `0x7383C0`, remove `0x7387A0`.
//! - `a1a_blend_mid_mission.tsv`: the same functions run forward from the LooseMovementNodes blend of each
//!   live civilian of `20261021_chris-jacobs-mid-mission.dmp`.

use mercs2_anim::graph::{
    draw_playback_rate, Blend, ClipEvent, ClipEventQueue, Sampler, SamplerClip, Track,
};
use std::collections::HashMap;

/// A table's rows (`#` lines and the header skipped), each by column name.
fn table(name: &str) -> Vec<HashMap<String, String>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/a1a").join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut lines = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty());
    let cols: Vec<&str> = lines.next().unwrap_or_else(|| panic!("{}: no header", path.display())).split('\t').collect();
    lines
        .enumerate()
        .map(|(n, l)| {
            let v: Vec<&str> = l.split('\t').collect();
            assert_eq!(v.len(), cols.len(), "{name} row {n}: {} fields for {} columns", v.len(), cols.len());
            cols.iter().zip(v).map(|(c, v)| (c.to_string(), v.to_string())).collect()
        })
        .collect()
}

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn f(s: &str) -> f32 {
    f32::from_bits(hex(s))
}

#[test]
fn the_rate_draw_equals_the_exe() {
    let rows = table("a1a_rate_draw_constructed.tsv");
    assert_eq!(rows.len(), 100);
    for (n, r) in rows.iter().enumerate() {
        let got = draw_playback_rate(hex(&r["guid"]), hex(&r["clip"]), f(&r["min"]), f(&r["max"]));
        assert_eq!(got.to_bits(), hex(&r["result"]), "row {n}: {r:?}");
    }
}

/// The named event set; `none` is the empty list and has no rows in the sets table.
fn events_of(sets: &HashMap<String, Vec<ClipEvent>>, name: &str) -> Vec<ClipEvent> {
    match sets.get(name) {
        Some(v) => v.clone(),
        None => {
            assert_eq!(name, "none", "event set {name} is not in a1a_sampler_event_sets.tsv");
            Vec::new()
        }
    }
}

#[test]
fn the_sampler_advance_equals_the_exe() {
    let mut sets: HashMap<String, Vec<ClipEvent>> = HashMap::new();
    for r in table("a1a_sampler_event_sets.tsv") {
        let i: usize = r["index"].parse().unwrap();
        let list = sets.entry(r["set"].clone()).or_default();
        assert_eq!(list.len(), i);
        list.push(ClipEvent { time: f(&r["time"]), a: hex(&r["a"]), b: hex(&r["b"]) });
    }
    let rows = table("a1a_sampler_advance_constructed.tsv");
    assert_eq!(rows.len(), 652);
    let mut queued = 0usize;
    for (n, r) in rows.iter().enumerate() {
        let rate = f(&r["rate"]);
        let mut s = Sampler {
            clip: Some(SamplerClip { hash: 0, duration: f(&r["dur"]), events: events_of(&sets, &r["events"]) }),
            time: f(&r["t"]),
            rate,
            inv_rate: 1.0 / rate,
            flags: 0,
            owner: 0,
            handle: 0,
        };
        let mut q = ClipEventQueue::new();
        q.mask = u8::from_str_radix(&r["mask"], 16).unwrap();
        s.advance(f(&r["dt"]), r["flags"].parse().unwrap(), 0x4004_B452, &mut q).unwrap_or_else(|e| panic!("row {n}: {e}"));
        assert_eq!(s.time.to_bits(), hex(&r["t_after"]), "row {n} time: {r:?}");
        assert_eq!(s.flags, u8::from_str_radix(&r["flags40_after"], 16).unwrap(), "row {n} flags: {r:?}");
        // A queue slot's words are `{guid, a, b}` (`0x67BEA5`: the 12 bytes at `esi`).
        let want: Vec<(u32, u32, u32, u8)> = match r["queue"].as_str() {
            "-" => Vec::new(),
            list => list
                .split(';')
                .map(|e| {
                    let p: Vec<&str> = e.split(',').collect();
                    (hex(p[1]), hex(p[2]), hex(p[0]), u8::from_str_radix(p[3], 16).unwrap())
                })
                .collect(),
        };
        let got: Vec<(u32, u32, u32, u8)> = q.entries().iter().map(|e| (e.a, e.b, e.guid, e.mask)).collect();
        assert_eq!(got, want, "row {n} queue: {r:?}");
        let counters: Vec<u32> = r["counters"].split(',').map(|c| c.parse().unwrap()).collect();
        assert_eq!(q.counters().to_vec(), counters, "row {n} counters: {r:?}");
        queued += got.len();
    }
    assert_eq!(queued, 364, "events queued across the table");
}

/// Rows of one gate state: the blend after step `step` of `case`.
struct State {
    count: usize,
    single: u8,
    tracks: Vec<(usize, Track)>,
}

fn blend_states(file: &str) -> Vec<(String, Vec<(usize, String, String, State)>)> {
    let mut cases: Vec<(String, Vec<(usize, String, String, State)>)> = Vec::new();
    for r in table(file) {
        let case = r["case"].clone();
        let step: usize = r["step"].parse().unwrap();
        if cases.last().map(|c| &c.0) != Some(&case) {
            cases.push((case.clone(), Vec::new()));
        }
        let steps = &mut cases.last_mut().unwrap().1;
        if steps.last().map(|s| s.0) != Some(step) {
            steps.push((
                step,
                r["op"].clone(),
                r["arg"].clone(),
                State { count: r["count"].parse().unwrap(), single: r["single"].parse().unwrap(), tracks: Vec::new() },
            ));
        }
        if r["pos"] != "-" {
            let t = Track {
                source: match hex(&r["source"]) {
                    0 => None,
                    s => Some(s),
                },
                progress: f(&r["p"]),
                rate: f(&r["rate"]),
                eased: f(&r["e"]),
                weight: f(&r["w"]),
                mask: None,
                flags: u8::from_str_radix(&r["flags"], 16).unwrap(),
                owner: 0,
            };
            steps.last_mut().unwrap().3.tracks.push((r["slot"].parse().unwrap(), t));
        }
    }
    cases
}

fn blend_of(state: &State) -> Blend {
    let n = state.tracks.iter().map(|(s, _)| s + 1).max().unwrap_or(0);
    let mut slots = vec![Track::free(); n];
    let mut active = Vec::new();
    for (slot, t) in &state.tracks {
        slots[*slot] = t.clone();
        active.push(*slot);
    }
    let single = if state.single == 0xFF { None } else { Some(state.single as usize) };
    Blend::from_state(slots, active, single, 0).unwrap_or_else(|e| panic!("{e}"))
}

fn check_blend(file: &str) -> usize {
    let mut compared = 0;
    for (case, steps) in blend_states(file) {
        let mut blend = blend_of(&steps[0].3);
        for (step, op, arg, want) in &steps[1..] {
            let a: Vec<&str> = arg.split(',').collect();
            match op.as_str() {
                "upd" => {
                    blend.update(f(a[0]));
                }
                "in" | "out" => {
                    let slot = blend.active()[a[0].parse::<usize>().unwrap()];
                    let t = &mut blend.slots_mut()[slot];
                    if op == "in" {
                        t.fade_in(f(a[1]));
                    } else {
                        t.fade_out(f(a[1]));
                    }
                }
                other => panic!("{case} step {step}: op {other}"),
            }
            assert_eq!(blend.active().len(), want.count, "{case} step {step} ({op} {arg}): count");
            assert_eq!(blend.single(), if want.single == 0xFF { None } else { Some(want.single as usize) }, "{case} step {step}: single");
            for (pos, (slot, w)) in want.tracks.iter().enumerate() {
                assert_eq!(blend.active()[pos], *slot, "{case} step {step}: slot at {pos}");
                let g = &blend.slots()[*slot];
                let bits = |t: &Track| (t.progress.to_bits(), t.rate.to_bits(), t.eased.to_bits(), t.weight.to_bits(), t.flags);
                assert_eq!(bits(g), bits(w), "{case} step {step} ({op} {arg}) track at {pos}");
            }
            compared += want.tracks.len();
        }
    }
    compared
}

#[test]
fn the_blend_update_and_fades_equal_the_exe_on_constructed_tracks() {
    assert_eq!(check_blend("a1a_blend_constructed.tsv"), 63, "track states compared");
}

#[test]
fn the_blend_update_and_fades_equal_the_exe_on_the_live_civilians() {
    assert_eq!(check_blend("a1a_blend_mid_mission.tsv"), 1024, "track states compared");
}

#[test]
fn a_released_track_leaves_the_active_list_like_the_exe() {
    // The `release_at_zero` rows end with tracks 1 and 2 only (track 0 faded out and was released).
    let cases = blend_states("a1a_blend_constructed.tsv");
    let (_, steps) = cases.iter().find(|(c, _)| c == "release_at_zero").unwrap();
    assert!(steps.iter().any(|(_, _, _, s)| s.count == 2), "a state with 2 active tracks");
    assert!(steps.iter().any(|(_, _, _, s)| s.count == 1), "a state with 1 active track");
}

/// The sampler binding draws a rate only for an ordered positive range (`0x743DE7..0x743E12`); the
/// table's default range (`-1`, `-1`) plays at 1.0.
#[test]
fn the_binding_rate_draws_only_for_a_positive_ordered_range() {
    use mercs2_anim::graph::binding_rate;
    assert_eq!(binding_rate(0x4004_B452, 0x28DB_44D8, -1.0, -1.0), 1.0);
    assert_eq!(binding_rate(0x4004_B452, 0x28DB_44D8, 0.0, 0.5), 1.0);
    assert_eq!(binding_rate(0x4004_B452, 0x28DB_44D8, 1.2, 1.0), 1.0);
    assert_eq!(binding_rate(0x4004_B452, 0x28DB_44D8, 0.9, 1.0), draw_playback_rate(0x4004_B452, 0x28DB_44D8, 0.9, 1.0));
}

#[test]
fn add_track_takes_the_first_free_slot_and_refuses_when_full() {
    let mut b = Blend::new(2, 7);
    assert_eq!(b.add_track(0.5), Ok(0));
    assert_eq!(b.add_track(1.0), Ok(1));
    let t = &b.slots()[0];
    assert_eq!((t.progress, t.eased, t.rate, t.weight, t.flags, t.owner), (1.0, 1.0, 0.0, 0.5, 0x28, 7));
    assert!(b.add_track(1.0).unwrap_err().contains("full"));
    assert_eq!(b.active(), &[0, 1]);
}
