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
//! - `a1a_blend_evaluate_constructed.tsv`: Blend Evaluate `0x736EC0` (`a1a_pose_emu.py`, x87 precision 53).
//! - `a20/a20_blend_additive_constructed.tsv`: the same Evaluate's additive second pass (`a20_blend_additive_emu.py`).
//! - `a21/a21_pose_snapshot_constructed.tsv`: the pose snapshot's capture `0x735DC0` (`a21_pose_snapshot_emu.py`).
//! - `a1a_globalsrt_constructed.tsv`: GlobalSRT Fixup Evaluate `0x744120`, the CRT sin / cos run from the
//!   capture's MSVCR80.
//! - `a1a_add_track_constructed.tsv`: `0x738500` and `0x7385A0`.

use mercs2_anim::graph::{
    draw_playback_rate, Blend, BonePose, ClipEvent, ClipEventQueue, GlobalSrt, PoseRef, Sampler, SamplerClip, Track,
};
use std::collections::HashMap;
use std::rc::Rc;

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
            clip: Some(SamplerClip { hash: 0, duration: f(&r["dur"]), root_speed: 0.0, events: events_of(&sets, &r["events"]), track_bones: Vec::new() }),
            time: f(&r["t"]),
            rate,
            inv_rate: 1.0 / rate,
            flags: 0,
            owner: 0,
            handle: 0,
            bones: None,
            track_map: Vec::new(),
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

fn pose_of(vals: &HashMap<String, String>) -> BonePose {
    let w: Vec<f32> = (0..12).map(|i| f(&vals[&format!("v{i}")])).collect();
    BonePose { translation: [w[0], w[1], w[2], w[3]], rotation: [w[4], w[5], w[6], w[7]], scale: [w[8], w[9], w[10], w[11]] }
}

fn bits_of(b: &BonePose) -> Vec<u32> {
    b.translation.iter().chain(&b.rotation).chain(&b.scale).map(|x| x.to_bits()).collect()
}

/// `a1a_blend_evaluate_constructed.tsv`: Blend Evaluate `0x736EC0` on constructed tracks and poses.
#[test]
fn the_blend_evaluate_equals_the_exe() {
    assert_eq!(check_blend_evaluate("a1a_blend_evaluate_constructed.tsv", |_| {}), (17, 99, 0), "cases, bones, differing bones");
}

/// Gate A20 (`a20_blend_additive_emu.py`): the same Evaluate with weighted tracks of modes 1 and 2, its second pass
/// `0x737423..0x73817F`. Controls: the two modes exchanged, and the additive tracks played as plain ones, must differ.
#[test]
fn the_blends_additive_pass_equals_the_exe() {
    const TABLE: &str = "../a20/a20_blend_additive_constructed.tsv";
    let (cases, bones, differing) = check_blend_evaluate(TABLE, |_| {});
    assert_eq!((cases, bones, differing), (26, 158, 0), "cases, bones, differing bones");
    let exchanged = check_blend_evaluate(TABLE, |flags| {
        if *flags & 7 != 0 {
            *flags ^= 3;
        }
    });
    assert!(exchanged.2 > bones / 2, "modes 1 and 2 exchanged: {exchanged:?}");
    let plain = check_blend_evaluate(TABLE, |flags| *flags &= !7);
    assert!(plain.2 > bones / 2, "additive tracks as plain ones: {plain:?}");
}

/// Gate A21 (`a21_pose_snapshot_emu.py`): the pose snapshot's capture `0x735DC0` on constructed instance records. Control:
/// every bone hung on the root must differ.
#[test]
fn the_pose_snapshots_capture_equals_the_exe() {
    let mut cases: Vec<(String, Vec<i16>, Vec<mercs2_core::PoseRecord>, Vec<BonePose>)> = Vec::new();
    for r in table("../a21/a21_pose_snapshot_constructed.tsv") {
        if cases.last().map(|c| &c.0) != Some(&r["case"]) {
            cases.push((r["case"].clone(), Vec::new(), Vec::new(), Vec::new()));
        }
        let c = cases.last_mut().unwrap();
        if r["kind"] == "in" {
            c.1.push(r["parent"].parse().unwrap());
            let v = |i: usize| f(&r[&format!("v{i}")]);
            c.2.push(mercs2_core::PoseRecord { pos: [v(0), v(1), v(2)], counter: 0, quat: [v(4), v(5), v(6), v(7)] });
        } else {
            c.3.push(pose_of(&r));
        }
    }
    assert_eq!(cases.iter().map(|c| c.3.len()).collect::<Vec<_>>(), [1, 3, 4, 7, 12]);
    for (name, parents, records, want) in &cases {
        let got = mercs2_anim::graph::captured_pose(parents, records).unwrap();
        assert_eq!(got.iter().map(bits_of).collect::<Vec<_>>(), want.iter().map(bits_of).collect::<Vec<_>>(), "{name}");
        if parents.iter().any(|&p| p > 0) {
            let flat: Vec<i16> = parents.iter().map(|&p| p.min(0)).collect();
            let other = mercs2_anim::graph::captured_pose(&flat, records).unwrap();
            assert_ne!(other.iter().map(bits_of).collect::<Vec<_>>(), want.iter().map(bits_of).collect::<Vec<_>>(), "{name}: control");
        }
    }
}

/// Runs [`Blend::evaluate`] on the cases of `file`, each track's flag byte passed through `flags_of`; answers the cases, the
/// bones compared and the bones that differ from the exe's.
fn check_blend_evaluate(file: &str, flags_of: fn(&mut u8)) -> (usize, usize, usize) {
    struct Case {
        count: usize,
        single: u8,
        reference: Vec<BonePose>,
        // (weight, eased, flags, has mask)
        tracks: Vec<(f32, f32, u8, bool)>,
        masks: HashMap<usize, Vec<f32>>,
        sources: HashMap<usize, Vec<BonePose>>,
        out: Vec<BonePose>,
        ret: String,
    }
    let mut cases: Vec<(String, Case)> = Vec::new();
    for r in table(file) {
        let name = r["case"].clone();
        if cases.last().map(|c| &c.0) != Some(&name) {
            cases.push((
                name.clone(),
                Case {
                    count: 0,
                    single: 0xFF,
                    reference: Vec::new(),
                    tracks: Vec::new(),
                    masks: HashMap::new(),
                    sources: HashMap::new(),
                    out: Vec::new(),
                    ret: String::new(),
                },
            ));
        }
        let c = &mut cases.last_mut().unwrap().1;
        let track: usize = r["track"].parse().unwrap_or(usize::MAX);
        let bone: usize = r["bone"].parse().unwrap_or(usize::MAX);
        match r["kind"].as_str() {
            "blend" => {
                c.count = hex(&r["v1"]) as usize;
                c.single = u8::from_str_radix(&r["v2"], 16).unwrap();
            }
            "ref" => c.reference.push(pose_of(&r)),
            "trk" => c.tracks.push((f(&r["v0"]), f(&r["v1"]), u8::from_str_radix(&r["v2"], 16).unwrap(), hex(&r["v3"]) == 1)),
            "msk" => {
                let m = c.masks.entry(track).or_default();
                assert_eq!(m.len(), bone);
                m.push(f(&r["v0"]));
            }
            "src" => {
                let s = c.sources.entry(track).or_default();
                assert_eq!(s.len(), bone);
                s.push(pose_of(&r));
            }
            "out" => c.out.push(pose_of(&r)),
            "ret" => c.ret = r["v0"].clone(),
            k => panic!("{name}: kind {k}"),
        }
    }
    let mut compared_bones = 0;
    let mut differing = 0;
    for (name, c) in &cases {
        let slots: Vec<Track> = c
            .tracks
            .iter()
            .enumerate()
            .map(|(i, &(w, e, mut flags, has_mask))| {
                flags_of(&mut flags);
                Track {
                    source: Some(i as u32 + 1),
                    progress: 1.0,
                    rate: 0.0,
                    eased: e,
                    weight: w,
                    mask: if has_mask { Some(c.masks[&i].clone()) } else { None },
                    flags,
                    owner: 0,
                }
            })
            .collect();
        let single = if c.single == 0xFF { None } else { Some(c.single as usize) };
        let blend = Blend::from_state(slots, (0..c.count).collect(), single, 0).unwrap();
        let pools: Vec<PoseRef> = (0..c.tracks.len()).map(|i| Rc::new(c.sources[&i].clone())).collect();
        let mut asked = Vec::new();
        let got = blend
            .evaluate(&c.reference, |id| {
                asked.push(id as usize - 1);
                Ok(pools[id as usize - 1].clone())
            })
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(got.len(), c.out.len(), "{name}: bones");
        for (j, (g, w)) in got.iter().zip(&c.out).enumerate() {
            if bits_of(g) != bits_of(w) {
                differing += 1;
                println!("{name}: bone {j}: port {:08X?}, exe {:08X?}", bits_of(g), bits_of(w));
            }
        }
        compared_bones += got.len();
        // The returned pointer is a source's pose (a single weighted track) or a new buffer.
        match c.ret.as_str() {
            "-" => assert!(pools.iter().all(|p| !Rc::ptr_eq(p, &got)), "{name}: a new pose was expected"),
            i => assert!(Rc::ptr_eq(&pools[i.parse::<usize>().unwrap()], &got), "{name}: source {i}'s pose was expected"),
        }
        // A source is asked for only when its track carries weight; a weightless track's is never evaluated.
        for &i in &asked {
            let (w, e, _, _) = c.tracks[i];
            assert!(w * e > mercs2_anim::graph::WEIGHT_EPSILON || single.is_some(), "{name}: weightless track {i}'s source was asked for");
        }
    }
    (cases.len(), compared_bones, differing)
}

/// `a1a_globalsrt_constructed.tsv`: GlobalSRT Fixup Evaluate `0x744120`, the CRT sine and cosine run from MSVCR80.
#[test]
fn the_global_srt_equals_the_exe() {
    let mut cases: Vec<(String, Vec<HashMap<String, String>>)> = Vec::new();
    for r in table("a1a_globalsrt_constructed.tsv") {
        if cases.last().map(|c| &c.0) != Some(&r["case"]) {
            cases.push((r["case"].clone(), Vec::new()));
        }
        cases.last_mut().unwrap().1.push(r);
    }
    assert_eq!(cases.len(), 41);
    for (name, rows) in &cases {
        let input = &rows[0];
        assert_eq!(input["kind"], "in");
        let mut srt = GlobalSrt::new(input["bone"].parse().unwrap());
        srt.yaw = f(&input["v0"]);
        srt.lean = f(&input["v1"]);
        srt.y_offset = f(&input["v2"]);
        let pose: Vec<BonePose> = rows.iter().filter(|r| r["kind"] == "pose").map(pose_of).collect();
        let after: Vec<BonePose> = rows.iter().filter(|r| r["kind"] == "after").map(pose_of).collect();
        let saved = rows.iter().find(|r| r["kind"] == "saved").unwrap();
        let got = srt.apply(&pose).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(got.len(), after.len(), "{name}");
        for (j, (g, w)) in got.iter().zip(&after).enumerate() {
            assert_eq!(bits_of(g), bits_of(w), "{name}: bone {j}");
        }
        let want_saved: Vec<u32> = (0..7).map(|i| hex(&saved[&format!("v{i}")])).collect();
        let got_saved: Vec<u32> = srt.saved_translation.iter().chain(&srt.saved_rotation).map(|x| x.to_bits()).collect();
        assert_eq!(got_saved, want_saved, "{name}: saved transform");
    }
}

/// `a1a_add_track_constructed.tsv`: `0x738500` and `0x7385A0` on constructed slot arrays.
#[test]
fn add_track_equals_the_exe() {
    let rows = table("a1a_add_track_constructed.tsv");
    assert_eq!(rows.len(), 37);
    for (n, r) in rows.iter().enumerate() {
        let max: usize = r["max"].parse().unwrap();
        let slots: Vec<Track> = if max == 0 {
            Vec::new()
        } else {
            r["flags_before"]
                .split(',')
                .map(|fl| Track { flags: u8::from_str_radix(fl, 16).unwrap(), owner: 0xAAAA, ..Track::free() })
                .collect()
        };
        assert_eq!(slots.len(), max, "row {n}");
        let mut b = Blend::from_state(slots, Vec::new(), None, 0xBEEF_0000).unwrap();
        // `0x7385A0` is the same routine with the weight argument fixed at 1.0.
        let weight = f(&r["weight"]);
        if r["entry"] == "7385A0" {
            assert_eq!(weight, 1.0, "row {n}");
        }
        let got = b.add_track(weight);
        if r["slot"] == "-" {
            assert!(got.unwrap_err().contains("full"), "row {n}: a full array has no slot");
            continue;
        }
        let slot: usize = r["slot"].parse().unwrap();
        assert_eq!(got, Ok(slot), "row {n}");
        let t = &b.slots()[slot];
        let want = (hex(&r["p"]), hex(&r["rate"]), hex(&r["e"]), hex(&r["w"]), u8::from_str_radix(&r["flags"], 16).unwrap(), hex(&r["owner"]));
        assert_eq!((t.progress.to_bits(), t.rate.to_bits(), t.eased.to_bits(), t.weight.to_bits(), t.flags, t.owner), want, "row {n}");
        assert!(t.mask.is_none() && t.source.is_none(), "row {n}: mask {:08X} source {:08X}", hex(&r["mask"]), hex(&r["source"]));
        assert_eq!((hex(&r["mask"]), hex(&r["source"])), (0, 0), "row {n}");
    }
}

/// `a1a_lookup_key_constructed.tsv`: the key builder `0x743B20` past its table fetch. A cell the exe
/// leaves as the sentinel is unset in `LookupKey`; a cell it writes is that value, a zero from an
/// `Equipment` record's zero class or name included.
#[test]
fn the_lookup_key_builder_equals_the_exe() {
    use mercs2_formats::anim_select::{AnimIdentity, EquipmentWords, HeldItems, LookupKey, NONE_SENTINEL};
    let rows = table("a1a_lookup_key_constructed.tsv");
    assert_eq!(rows.len(), 103);
    let mut written_zero = 0;
    for (n, r) in rows.iter().enumerate() {
        let (primary, in_use) = (hex(&r["primary"]), hex(&r["in_use"]));
        let equipment = |item: u32| -> Option<EquipmentWords> {
            if item == primary && r["eq_p"] == "1" {
                Some(EquipmentWords { class: hex(&r["p_class"]), name: hex(&r["p_name"]) })
            } else if item == in_use && r["eq_u"] == "1" {
                Some(EquipmentWords { class: hex(&r["u_class"]), name: hex(&r["u_name"]) })
            } else {
                None
            }
        };
        let identity = (r["id"] == "1").then(|| AnimIdentity { gender: hex(&r["gender"]), character: hex(&r["character"]) });
        let held = (r["inv"] == "1").then_some(HeldItems { primary, in_use });
        let key = LookupKey::of_human(identity, held, equipment);
        let cell = |c: &str| match hex(&r[c]) {
            NONE_SENTINEL => None,
            v => Some(v),
        };
        // Gender and CharacterName are written only when non-zero (0x743C16..0x743C2C): 0 is their unset.
        let identity_word = |c: &str| cell(c).unwrap_or(0);
        assert_eq!((key.gender, key.character), (identity_word("k1"), identity_word("k2")), "row {n}: {r:?}");
        let have = [key.primary_equipment_class, key.primary_equipment_name, key.in_use_equipment_class, key.in_use_equipment_name];
        let want = [cell("k3"), cell("k4"), cell("k5"), cell("k6")];
        assert_eq!(have, want, "row {n}: {r:?}");
        assert_eq!(hex(&r["k0"]), NONE_SENTINEL, "row {n}: the Handle cell is never written");
        written_zero += want.iter().filter(|c| **c == Some(0)).count();
    }
    assert!(written_zero >= 3, "the table writes a zero class or name through the key builder");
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
