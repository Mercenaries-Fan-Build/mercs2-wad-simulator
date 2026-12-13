//! Gate A6: the human animation controller's build at listener idx42 ([`mercs2_engine::spawn::HumanAnimationControllerNEW`])
//! against the exe's `0x689620` + `0x689790` → `0x689B90` → `0x738A60` + `0x738E00` run in the notes emulator on the four live
//! civilians of the mid-mission capture, from four fixed values of the game LCG `[0xDFCBAC]`
//! ([`a6_civ_build_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/a6_civ_build_emu.py)).
//! The exe's run reads the capture's own AnimationLookup, records and resident clip assets; the port's reads the retail
//! `vz.wad` (the template's `Label`, `HumanAnimationSet` and `_HumanPhysics` records, the AnimationLookup, the model's
//! skeleton and [`mercs2_engine::game_world::load_clip`]).
//!
//! `gate_data/npc_actors/a6_civ_build.tsv`, numbers only. Per civilian and case: the controller (Civ flag, the node, the top
//! track's progress, rate, eased weight, weight and flags), every modelled word of the 0x344-byte node (samplers: time, rate,
//! reciprocal, flags, owner, handle and bound clip; the blend's tracks, count and single; the root fixup; the foot placement;
//! the node's own fields), the leg solvers' bones, the LCG state after the build; per civilian the skeleton table Init reads.
//! Cases: `live` (the capture's records) and `norow` (S1's handle is one no AnimationLookup row has: no draw, S1 unbound).
//! Bit for bit, no tolerance. Cross-check: the capture's own nodes hold clips of the rows the port's queries keep, at the rate
//! the binding gives them.
//!
//! Negative controls: one LCG step per lookup, and a draw for the row-less lookup, each disagree with the exe's LCG states.
//!
//! Game-gated: built by the `retail` feature.

use mercs2_anim::civ::CivLandMovement;
use mercs2_anim::graph::{binding_rate, BoneTable};
use mercs2_core::random::{Lcg, LCG_ADD, LCG_MUL};
use mercs2_engine::game_world::{civ_skeleton_of, load_clip};
use mercs2_engine::spawn::{CivInputs, HumanAnimationControllerNEW, StanceNode, CIV_HANDLES, DEFAULT_STANCE, LABEL_CIV};
use mercs2_engine::wad;
use mercs2_formats::anim_select::{LookupKey, LookupRow};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn words(s: &str) -> Vec<u32> {
    s.split(',').map(hex).collect()
}

fn vz_wad_path() -> String {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::local_config_vz_wad(start).unwrap_or_else(|e| panic!("{e}"));
    path.to_str().unwrap_or_else(|| panic!("vz.wad path is not UTF-8: {}", path.display())).to_string()
}

/// One emulated build: the rows of one (key, case).
#[derive(Default)]
struct Run {
    input: Vec<u32>,
    xf: Vec<u32>,
    ctrl: Vec<String>,
    node: HashMap<u32, u32>,
    assets: BTreeMap<usize, Vec<u32>>,
    tracks: BTreeMap<usize, Vec<String>>,
    solvers: Vec<[u16; 3]>,
    lookups: Vec<Vec<u32>>,
    lcg: u32,
}

struct Table {
    runs: BTreeMap<(u32, String), Run>,
    skeletons: BTreeMap<u32, (usize, u32, Vec<(u32, u32)>)>,
    captured: BTreeMap<(u32, usize), Vec<u32>>,
}

fn table() -> Table {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/npc_actors/a6_civ_build.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut t = Table { runs: BTreeMap::new(), skeletons: BTreeMap::new(), captured: BTreeMap::new() };
    for l in text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).skip(1) {
        let r: Vec<&str> = l.split('\t').collect();
        let key = hex(r[1]);
        match r[0] {
            "skel" => {
                let w: Vec<&str> = r[4].split(',').collect();
                t.skeletons.insert(key, (w[0].parse().unwrap(), hex(w[1]), Vec::new()));
            }
            "bone" => {
                let w = words(r[4]);
                let s = t.skeletons.get_mut(&key).unwrap_or_else(|| panic!("bone row before the skel row of 0x{key:08X}"));
                assert_eq!(r[3].parse::<usize>().unwrap(), s.2.len());
                s.2.push((w[0], w[1]));
            }
            "captured" => {
                t.captured.insert((key, r[3].parse().unwrap()), words(r[4]));
            }
            kind => {
                let run = t.runs.entry((key, r[2].to_string())).or_default();
                match kind {
                    "in" => run.input = words(r[4]),
                    "xf" => run.xf = words(r[4]),
                    "ctrl" => run.ctrl = r[4].split(',').map(str::to_string).collect(),
                    "node" => {
                        run.node.insert(hex(r[3]), hex(r[4]));
                    }
                    "asset" => {
                        run.assets.insert(r[3].parse().unwrap(), r[4].split(',').map(hex).collect());
                    }
                    "track" => {
                        run.tracks.insert(r[3].parse().unwrap(), r[4].split(',').map(str::to_string).collect());
                    }
                    "solver" => run.solvers.push(<[u16; 3]>::try_from(r[4].split(',').map(|v| u16::from_str_radix(v, 16).unwrap()).collect::<Vec<_>>()).unwrap()),
                    "lookup" => run.lookups.push(words(r[4])),
                    "event" => {}
                    "lcg" => run.lcg = hex(r[4]),
                    k => panic!("unknown row kind {k}"),
                }
            }
        }
    }
    t
}

/// Every modelled word of the node as `(label, node offset, mask, value)`, the sampler's asset word as its clip's hash
/// (`gates/a6_civ_build_emu.py` writes it so); the words of `civ_init_gates.rs`.
fn modelled(n: &CivLandMovement) -> Vec<(String, u32, u32, u32)> {
    let b = |x: f32| x.to_bits();
    let mut w: Vec<(String, u32, u32, u32)> = Vec::new();
    let mut put = |label: &str, off: u32, mask: u32, v: u32| w.push((label.to_string(), off, mask, v));
    put("guid", 0x2C, !0, n.guid);
    put("mode", 0x30, !0, n.mode as u32);
    put("band", 0x34, !0, n.band as u32);
    for (i, s) in n.samplers.iter().enumerate() {
        let base = 0x38 + 0x50 * i as u32;
        put(&format!("S{i}.asset"), base + 0x28, !0, s.clip.as_ref().map_or(0, |c| c.hash));
        put(&format!("S{i}.time"), base + 0x30, !0, b(s.time));
        put(&format!("S{i}.rate"), base + 0x34, !0, b(s.rate));
        put(&format!("S{i}.inv_rate"), base + 0x38, !0, b(s.inv_rate));
        put(&format!("S{i}.flags"), base + 0x40, 0xFF, u32::from(s.flags));
        put(&format!("S{i}.owner"), base + 0x44, !0, s.owner);
        put(&format!("S{i}.handle"), base + 0x48, !0, s.handle);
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
    let fp = &n.foot;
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

/// The LCG states after each lookup under a draw policy: `steps` generator steps per lookup that keeps a row, and one draw
/// for a lookup without one when `draw_without_row`.
fn lcg_states(seed: u32, rows: &[Option<LookupRow>; 4], steps: u32, draw_without_row: bool) -> Vec<u32> {
    let mut x = seed;
    rows.iter()
        .map(|r| {
            if r.is_some() || draw_without_row {
                for _ in 0..steps {
                    x = x.wrapping_mul(LCG_MUL).wrapping_add(LCG_ADD);
                }
            }
            x
        })
        .collect()
}

/// Every template of vz.wad with the Civ label reads what its spawn reads (`StreamingWorld::human_animation_controller`): the
/// model's skeleton table and, under its own key, the four handles' rows and every clip asset they list. A clip the loader cannot
/// build would stop every spawn of that template. One labelled human template names a model no ASET row of vz.wad has ("Civ
/// Journalist D (female)" `0x800082DD`, model `0xCB5ADB19`): its activation's ModelName poll (idx4 `0x669A50`, the model resident)
/// never answers, so idx42 never runs for it; it is listed, not read.
#[test]
fn every_civ_template_reads_its_civ_node_inputs() {
    let path = vz_wad_path();
    let mut assets = mercs2_engine::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let selector = templates.animation_lookup.as_ref().expect("load reads the AnimationLookup");
    let mut w = wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));
    let civ: Vec<u32> = templates.labels.iter().filter(|(_, l)| l.contains(&LABEL_CIV)).map(|(&k, _)| k).collect();
    let mut failures = Vec::new();
    let mut no_model = Vec::new();
    let mut read = 0;
    for &template in &civ {
        // the humans: a `_HumanPhysics` record (listener idx16) and a model (idx4)
        let Some(&model) = templates.models.get(&template) else { continue };
        if !templates.humans.contains_key(&template) {
            continue;
        }
        let lods = match wad::extract_model_lods(&mut w, model) {
            Ok(l) => l,
            Err(e) => {
                assert_eq!(e, format!("no model ASET for 0x{model:08X}"), "template 0x{template:08X}");
                no_model.push(template);
                continue;
            }
        };
        let result = (|| -> Result<(), String> {
            let hashes = mercs2_formats::render_node::skeleton_bones(&lods[0].container)?;
            let bones = Arc::new(BoneTable::of_skeleton(&hashes)?);
            let skeleton = Arc::new(civ_skeleton_of(&mut w, model)?);
            let key = LookupKey::of_human(templates.animation_sets.get(&template).copied(), None, |_| None);
            let inputs = CivInputs::read(selector, &key, CIV_HANDLES, bones, skeleton, |clip| load_clip(&mut w, clip))?;
            if inputs.rows.iter().any(Option::is_none) {
                return Err(format!("a handle without a row: {:?}", inputs.rows.iter().map(Option::is_some).collect::<Vec<_>>()));
            }
            Ok(())
        })();
        match result {
            Ok(()) => read += 1,
            Err(e) => failures.push(format!("template 0x{template:08X} model 0x{model:08X}: {e}")),
        }
    }
    println!("civ templates: {} labelled, {read} human templates read, without a model {no_model:08X?}", civ.len());
    assert!(failures.is_empty(), "{} civ templates fail:\n{}", failures.len(), failures.join("\n"));
    assert_eq!(no_model, vec![0x8000_82DD], "the labelled human templates whose model is in no ASET row");
    assert_eq!(read, 37);
}

#[test]
fn the_idx42_build_equals_the_exe_on_the_four_civilians() {
    let t = table();
    assert_eq!(t.runs.len(), 32, "four civilians, two cases, four seeds");
    let path = vz_wad_path();
    let mut assets = mercs2_engine::asset::AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"));
    let templates = mercs2_engine::worldutil::TemplateRecords::load(&mut assets).unwrap_or_else(|e| panic!("{e}"));
    let selector = templates.animation_lookup.as_ref().expect("load reads the AnimationLookup");
    let mut w = wad::open(&path).unwrap_or_else(|e| panic!("open {path}: {e}"));

    let mut compared = 0usize;
    let mut negatives = [0usize; 2];
    let mut skeletons_checked = 0usize;
    let mut rows_of: HashMap<u32, [Option<LookupRow>; 4]> = HashMap::new();
    for ((key, case), run) in &t.runs {
        let what = format!("0x{key:08X} {case}");
        let [guid, seed, template, stance, character, h0, h1, h2, h3] = <[u32; 9]>::try_from(run.input.clone()).unwrap();
        assert_eq!(guid, *key);
        assert_eq!(stance, DEFAULT_STANCE, "{what}: the captured civilians are Upright");
        let handles = [h0, h1, h2, h3];

        // the Civ flag: the template's Label records (0x689790's walk)
        let civ = templates.labels.get(&template).is_some_and(|l| l.contains(&LABEL_CIV));
        assert_eq!(u32::from(civ), hex(&run.ctrl[0]), "{what}: +0xC2");

        // the skeleton Init reads: the model's skeleton-flag prefix as a table, against the exe's table
        let model = *templates.models.get(&template).unwrap_or_else(|| panic!("{what}: template 0x{template:08X} has no ModelName"));
        let lods = wad::extract_model_lods(&mut w, model).unwrap_or_else(|e| panic!("{what}: {e}"));
        let hashes = mercs2_formats::render_node::skeleton_bones(&lods[0].container).unwrap_or_else(|e| panic!("{what}: {e}"));
        let bones = Arc::new(BoneTable::of_skeleton(&hashes).unwrap_or_else(|e| panic!("{what}: {e}")));
        let (slots, missing, table) = &t.skeletons[key];
        assert_eq!(table.len(), *slots, "{what}: skeleton rows");
        let present: Vec<&(u32, u32)> = table.iter().filter(|(h, _)| *h != 0).collect();
        assert_eq!(present.len(), hashes.len(), "{what}: the exe's skeleton holds {} bones, the model's prefix {}", present.len(), hashes.len());
        for &&(h, v) in &present {
            assert_eq!(bones.lookup(h), v, "{what}: bone 0x{h:08X}");
        }
        assert_eq!(*missing, BoneTable::SKELETON_MISSING, "{what}: the missing value");
        assert_eq!((2 * hashes.len()).next_power_of_two(), *slots, "{what}: of_skeleton's slot count");
        skeletons_checked += 1;

        // the key 0x743B20 builds: the template's HumanAnimationSet, no RuntimeInventory
        let identity = templates.animation_sets.get(&template).copied();
        let lookup_key = LookupKey::of_human(identity, None, |_| None);
        if case.starts_with("live") {
            assert_eq!(lookup_key.character, character, "{what}: the key's CharacterName against the exe's record");
        }
        let skeleton = Arc::new(civ_skeleton_of(&mut w, model).unwrap_or_else(|e| panic!("{what}: {e}")));
        let inputs = CivInputs::read(selector, &lookup_key, handles, bones, skeleton, |clip| load_clip(&mut w, clip)).unwrap_or_else(|e| panic!("{what}: {e}"));
        for (i, row) in inputs.rows.iter().enumerate() {
            if let Some(r) = row {
                assert_eq!(r.character, selector.shared_character(), "{what}: S{i}'s row is a shared one (0x743D1E's rejection is not exercised)");
            }
        }
        let rows = inputs.rows.clone();
        let physics = templates.humans.get(&template).unwrap_or_else(|| panic!("{what}: no _HumanPhysics record"));
        let speeds = [physics.upright_walk_speed, physics.upright_jog_speed, physics.upright_run_speed];
        let orientation = [run.xf[4], run.xf[5], run.xf[6], run.xf[7]].map(f32::from_bits);

        let mut c = HumanAnimationControllerNEW::spawned(guid, civ, Some(inputs));
        let mut rng = Lcg::new(seed);
        let mut no_soldier = |_: mercs2_anim::soldier::SoldierClass, _: &mut Lcg, _: &mut u16| Err("gate A6's humans carry the Civ label: no soldier node".to_string());
        let mut rt_flags = 0;
        let mut reads = mercs2_engine::spawn::DispatchReads { speeds: Some(speeds), orientation: Some(orientation), rng: &mut rng, soldier: &mut no_soldier };
        c.activate(stance, &mut reads, &mut rt_flags).unwrap_or_else(|e| panic!("{what}: {e}"));

        // the LCG: the state after the build, and after each lookup
        assert_eq!(rng.state, run.lcg, "{what}: LCG after the build");
        let states: Vec<u32> = run.lookups.iter().map(|l| l[1]).collect();
        assert_eq!(lcg_states(seed, &rows, 2, false), states, "{what}: LCG after each lookup");
        negatives[0] += usize::from(lcg_states(seed, &rows, 1, false) != states);
        if rows.iter().any(Option::is_none) {
            negatives[1] += usize::from(lcg_states(seed, &rows, 2, true) != states);
        }
        compared += 2;

        // the controller: the node at +0x94, the top Blend's one track at +0x88
        let Some(StanceNode::Civ(node)) = &c.node else { panic!("{what}: no civ node") };
        assert_eq!(hex(&run.ctrl[1]), 1, "{what}: the exe built a node");
        assert_eq!(hex(&run.ctrl[2]), 0, "{what}: +0x98 of a civ node");
        assert_eq!(c.top.active().len() as u32, run.ctrl[3].parse::<u32>().unwrap(), "{what}: top blend count");
        let tr = &c.top.slots()[c.track.expect("a track")];
        let got = [tr.progress.to_bits(), tr.rate.to_bits(), tr.eased.to_bits(), tr.weight.to_bits(), u32::from(tr.flags)];
        let want: Vec<u32> = run.ctrl[4..9].iter().map(|s| hex(s)).collect();
        assert_eq!(got.to_vec(), want, "{what}: the top track (progress, rate, eased, weight, flags)");
        compared += 4;

        // the node, word by word
        for (label, off, mask, got) in modelled(node) {
            let want = run.node[&(off & !3)];
            assert_eq!(got & mask, want & mask, "{what}: {label} (+0x{off:X}) got {got:08X} want {want:08X}");
            compared += 1;
        }
        for (i, s) in node.samplers.iter().enumerate() {
            let a = &run.assets[&i];
            let kind = s.clip.as_ref().map_or(0, |k| u32::from(c.civ_inputs.as_ref().unwrap().assets[&k.hash].kind));
            assert_eq!([s.clip.as_ref().map_or(0, |k| k.hash), kind], [a[0], a[1]], "{what}: S{i}'s asset (clip, type)");
            compared += 1;
        }
        for (i, tk) in node.blend.slots().iter().enumerate() {
            let want = &run.tracks[&i];
            let got = [tk.progress.to_bits(), tk.rate.to_bits(), tk.eased.to_bits(), tk.weight.to_bits()];
            assert_eq!(got.to_vec(), want[..4].iter().map(|s| hex(s)).collect::<Vec<_>>(), "{what}: node track T{i}");
            assert_eq!(u32::from(tk.mask.is_some()), want[4].parse::<u32>().unwrap(), "{what}: node track T{i} mask");
            assert_eq!(u32::from(tk.flags), hex(&want[5]), "{what}: node track T{i} flags");
            compared += 1;
        }
        assert_eq!(node.foot.leg_bones.to_vec(), run.solvers, "{what}: leg solver bones");
        compared += 1;
        if case.starts_with("live") {
            rows_of.insert(guid, rows);
        }
    }

    // the capture's own nodes, drawn from an LCG state it does not hold: each clip is one of the row's, at the binding's rate
    for (&(key, i), cap) in &t.captured {
        let rows = &rows_of[&key];
        let row = rows[i].as_ref().unwrap_or_else(|| panic!("0x{key:08X} S{i}: no row"));
        assert_eq!(cap[0], CIV_HANDLES[i], "0x{key:08X} S{i}: the captured handle");
        assert!(row.clips.contains(&cap[1]), "0x{key:08X} S{i}: captured clip 0x{:08X} is not one of the row's {:08X?}", cap[1], row.clips);
        assert_eq!(cap[2], binding_rate(key, cap[1], row.min_time_scale, row.max_time_scale).to_bits(), "0x{key:08X} S{i}: captured rate");
        assert_eq!(cap[3], key, "0x{key:08X} S{i}: captured owner");
    }
    assert_eq!(t.captured.len(), 16);
    assert_eq!(skeletons_checked, 32);
    assert_eq!(negatives, [32, 16], "negative controls: one step per lookup, a draw without a row");
    println!("A6: {} runs, {compared} words equal the exe's; negative controls {negatives:?} disagree", t.runs.len());
}
