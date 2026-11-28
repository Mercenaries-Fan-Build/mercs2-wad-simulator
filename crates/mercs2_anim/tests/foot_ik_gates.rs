//! Gate A3: `mercs2_anim::ik` (the foot IK solver `0x9EFD00`, its ground probe `0x9EF870`, the two-joint solver `0x886240`,
//! the constructor `0x9EF650`, the input record `0x9EF840`) and `mercs2_anim::pose`'s `hkaPose` (`0x8783B0`, `0x879E60`),
//! quaternion routines (`0x87C1C0`, `0x886040`, `0x88D960`) and SSE inverse compose (`0x440B50`) against the exe's bytes run in
//! the notes emulator
//! ([`a3_foot_ik_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/a3_foot_ik_emu.py))
//! on the live Foot Placement solvers of the mid-mission capture.
//!
//! `gate_data/a3/a3_foot_ik_mid_mission.tsv`, numbers only (floats as f32 bit patterns): per sequence the solver's words before
//! the first frame, per frame the input record, the leg bones' local records, every castRay request and answer, the output
//! record, the solver's words after, and every pose bone the exe changed. Every compared value must match bit for bit.
//!
//! Solver words compared: the setup's bone indices and fields (`+0x14..+0x18`, `+0x20..+0x84`) and the state (`+0x90`, `+0x94`,
//! `+0xA0..+0xB4`, `+0xC0..+0xEC`). Not compared: the vtable and reference count (`+0x00..+0x0C`), the skeleton pointer
//! (`+0x10`, the pose's parents here), the setup's padding (`+0x1A..+0x1F`, `+0x85..+0x8F`) and the words the exe never writes
//! (`+0x98`, `+0x9C`, `+0xB5..+0xBF`).

use mercs2_anim::graph::BonePose;
use mercs2_anim::ik::{FootIkInput, FootIkSetup, FootPlacementIkSolver, FootRayCast};
use mercs2_anim::pose::{
    qs_set_mul_inverse_mul_sse, quat_perpendicular, quat_shortest_rotation, quat_shortest_rotation_damped, HkaPose,
};
use std::collections::{HashMap, VecDeque};

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn words(s: &str) -> Vec<u32> {
    s.split(',').map(hex).collect()
}

fn fw(w: u32) -> f32 {
    f32::from_bits(w)
}

fn v4(w: &[u32]) -> [f32; 4] {
    [fw(w[0]), fw(w[1]), fw(w[2]), fw(w[3])]
}

fn record(w: &[u32]) -> BonePose {
    BonePose { translation: v4(&w[0..4]), rotation: v4(&w[4..8]), scale: v4(&w[8..12]) }
}

fn record_words(r: &BonePose) -> Vec<u32> {
    r.translation.iter().chain(&r.rotation).chain(&r.scale).map(|x| x.to_bits()).collect()
}

fn bits4(v: [f32; 4]) -> Vec<u32> {
    v.iter().map(|x| x.to_bits()).collect()
}

fn rows() -> Vec<Vec<String>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/a3/a3_foot_ik_mid_mission.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).skip(1).map(|l| l.split('\t').map(str::to_string).collect()).collect()
}

/// The setup at solver `+0x10` from the solver's words (index = offset / 4).
fn setup(w: &[u32]) -> FootIkSetup {
    FootIkSetup {
        hip: (w[5] & 0xFFFF) as i16 as usize,
        knee: (w[5] >> 16) as i16 as usize,
        ankle: (w[6] & 0xFFFF) as i16 as usize,
        knee_axis: v4(&w[8..12]),
        foot_end: v4(&w[12..16]),
        world_up: v4(&w[16..20]),
        model_up: v4(&w[20..24]),
        ground_height: fw(w[24]),
        planted_height: fw(w[25]),
        raised_height: fw(w[26]),
        max_height: fw(w[27]),
        min_height: fw(w[28]),
        knee_cos_lower: fw(w[29]),
        knee_cos_upper: fw(w[30]),
        ray_up: fw(w[31]),
        ray_down: fw(w[32]),
        foot_locking: w[33] & 0xFF != 0,
    }
}

fn solver(w: &[u32]) -> FootPlacementIkSolver {
    FootPlacementIkSolver {
        setup: setup(w),
        weight: fw(w[36]),
        previous_displacement: fw(w[37]),
        previous_normal: v4(&w[40..44]),
        previous_height: fw(w[44]),
        locked: w[45] & 0xFF != 0,
        locked_ankle: v4(&w[48..52]),
        locked_foot_end: v4(&w[52..56]),
        lock_offset: v4(&w[56..60]),
    }
}

/// The compared solver words: (offset, expected, got).
fn check_solver(what: &str, w: &[u32], s: &FootPlacementIkSolver) {
    let st = &s.setup;
    let mut got: Vec<(usize, u32)> = vec![
        (0x14, st.hip as u32 & 0xFFFF | (st.knee as u32 & 0xFFFF) << 16),
        (0x18, st.ankle as u32 & 0xFFFF),
        (0x60, st.ground_height.to_bits()),
        (0x64, st.planted_height.to_bits()),
        (0x68, st.raised_height.to_bits()),
        (0x6C, st.max_height.to_bits()),
        (0x70, st.min_height.to_bits()),
        (0x74, st.knee_cos_lower.to_bits()),
        (0x78, st.knee_cos_upper.to_bits()),
        (0x7C, st.ray_up.to_bits()),
        (0x80, st.ray_down.to_bits()),
        (0x84, st.foot_locking as u32),
        (0x90, s.weight.to_bits()),
        (0x94, s.previous_displacement.to_bits()),
        (0xB0, s.previous_height.to_bits()),
        (0xB4, s.locked as u32),
    ];
    for (base, v) in [
        (0x20, st.knee_axis),
        (0x30, st.foot_end),
        (0x40, st.world_up),
        (0x50, st.model_up),
        (0xA0, s.previous_normal),
        (0xC0, s.locked_ankle),
        (0xD0, s.locked_foot_end),
        (0xE0, s.lock_offset),
    ] {
        for (i, x) in v.iter().enumerate() {
            got.push((base + 4 * i, x.to_bits()));
        }
    }
    for (off, g) in got {
        let mut e = w[off / 4];
        if off == 0x18 {
            e &= 0xFFFF;
        }
        if off == 0x84 || off == 0xB4 {
            e &= 0xFF;
        }
        assert_eq!(g, e, "{what}: solver +0x{off:02X} got {g:08X} want {e:08X}");
    }
}

/// The castRay answers of one frame, replayed in order; each request must be the one the exe made.
struct Replay {
    what: String,
    calls: VecDeque<(Vec<u32>, u32, bool, u32, Vec<u32>)>,
}

impl FootRayCast for Replay {
    fn cast_ray(&mut self, from: [f32; 4], to: [f32; 4], fraction: &mut f32, normal: &mut [f32; 4]) -> bool {
        let (req, frac_in, hit, frac_out, nrm) =
            self.calls.pop_front().unwrap_or_else(|| panic!("{}: a castRay the exe did not make", self.what));
        let mut got = bits4(from);
        got.extend(bits4(to));
        assert_eq!(got, req, "{}: castRay from / to", self.what);
        assert_eq!(fraction.to_bits(), frac_in, "{}: castRay fraction on entry", self.what);
        if hit {
            *fraction = fw(frac_out);
            *normal = v4(&nrm);
        }
        hit
    }
}

struct Skeleton {
    parents: Vec<i16>,
    reference: Vec<BonePose>,
}

fn skeletons(all: &[Vec<String>]) -> HashMap<u32, Skeleton> {
    let mut out: HashMap<u32, Skeleton> = HashMap::new();
    for r in all.iter().filter(|r| r[0] == "skel") {
        let parents: Vec<i16> = r[3].split(',').map(|p| p.parse::<i16>().unwrap()).collect();
        assert_eq!(parents.len(), r[2].parse::<usize>().unwrap());
        out.insert(r[1].parse().unwrap(), Skeleton { reference: vec![BonePose::ZERO; parents.len()], parents });
    }
    for r in all.iter().filter(|r| r[0] == "ref") {
        let s = out.get_mut(&r[1].parse().unwrap()).unwrap();
        s.reference[r[2].parse::<usize>().unwrap()] = record(&words(&r[3]));
    }
    out
}

/// The pose after a call against the exe's changed-bone rows: every other bone keeps flags 2, its starting local record and a
/// zero model record.
fn check_pose(what: &str, pose: &HkaPose, start: &[BonePose], changed: &HashMap<usize, (u32, Vec<u32>, Vec<u32>)>) {
    for b in 0..start.len() {
        let (fl, lo, mo) = match changed.get(&b) {
            Some((fl, lo, mo)) => (*fl, lo.clone(), mo.clone()),
            None => (2, record_words(&start[b]), vec![0; 12]),
        };
        assert_eq!(pose.flags[b], fl, "{what}: bone {b} flags");
        assert_eq!(record_words(&pose.local[b]), lo, "{what}: bone {b} local record");
        assert_eq!(record_words(&pose.model[b]), mo, "{what}: bone {b} model record");
    }
}

#[test]
fn foot_ik_solver_matches_the_exe_on_live_solvers() {
    let all = rows();
    let skels = skeletons(&all);
    let seqs: Vec<&Vec<String>> = all.iter().filter(|r| r[0] == "seq").collect();
    assert_eq!(seqs.len(), 10, "sequences in the table");
    let mut frames_run = 0;
    let mut rays_run = 0;
    let mut hits = 0;
    let mut weighted = 0;
    let mut origins: HashMap<String, usize> = HashMap::new();
    for seq in seqs {
        let n = &seq[1];
        let skel = &skels[&seq[2].parse::<u32>().unwrap()];
        let origin = seq[3].clone();
        *origins.entry(origin.clone()).or_default() += 1;
        let w0 = words(&seq[4]);
        let mut s = solver(&w0);
        if origin != "live" {
            // 0x9EF650 on the setup: the state words it writes
            let built = FootPlacementIkSolver::new(setup(&w0));
            check_solver(&format!("seq {n} ({origin}) constructor"), &w0, &built);
            s = built;
        }
        let frames: Vec<&Vec<String>> = all.iter().filter(|r| r[0] == "frame" && &r[1] == n).collect();
        assert_eq!(frames.len(), 11, "seq {n}: frames");
        for fr in frames {
            let k = &fr[2];
            let what = format!("seq {n} ({origin}) frame {k}");
            let inp = words(&fr[3]);
            let mut local = skel.reference.clone();
            for r in all.iter().filter(|r| r[0] == "loc" && &r[1] == n && &r[2] == k) {
                local[r[3].parse::<usize>().unwrap()] = record(&words(&r[4]));
            }
            let mut pose = HkaPose::from_local(skel.parents.clone(), &local).unwrap();
            // 0x744560's read of the ankle's model record (0x8783B0) is the input's +0x00 record
            let ankle = pose.bone_model(s.setup.ankle).unwrap();
            assert_eq!(record_words(&ankle), inp[0..12].to_vec(), "{what}: ankle model record (0x8783B0)");
            let mut input = FootIkInput::new(ankle, record(&inp[12..24]));
            if k == "0" {
                let d = FootIkInput::new(ankle, record(&inp[12..24]));
                let got = [d.on_off_gain, d.ascending_gain, d.descending_gain, d.planted_gain, d.raised_gain, d.unlock_gain];
                let got: Vec<u32> = got.iter().map(|x| x.to_bits()).collect();
                assert_eq!(got, inp[26..32].to_vec(), "{what}: 0x9EF840 gains");
                assert_eq!(inp[24] & 0xFF, 1, "{what}: 0x9EF840 on byte");
            }
            input.on = inp[24] & 0xFF != 0;
            input.on_off_gain = fw(inp[26]);
            input.ascending_gain = fw(inp[27]);
            input.descending_gain = fw(inp[28]);
            input.planted_gain = fw(inp[29]);
            input.raised_gain = fw(inp[30]);
            input.unlock_gain = fw(inp[31]);
            let calls: VecDeque<_> = all
                .iter()
                .filter(|r| r[0] == "ray" && &r[1] == n && &r[2] == k)
                .map(|r| {
                    let after = words(&r[7]);
                    (words(&r[4]), hex(&r[5]), &r[6] == "1", after[0], after[1..5].to_vec())
                })
                .collect();
            rays_run += calls.len();
            let mut ray = Replay { what: what.clone(), calls };
            let start: Vec<BonePose> = pose.local.clone();
            let out = s.solve(&input, &mut pose, &mut ray).unwrap_or_else(|e| panic!("{what}: {e}"));
            assert!(ray.calls.is_empty(), "{what}: {} castRay calls the port did not make", ray.calls.len());
            let o = all.iter().find(|r| r[0] == "out" && &r[1] == n && &r[2] == k).unwrap();
            let ow = words(&o[3]);
            assert_eq!(out.vertical_error.to_bits(), ow[0], "{what}: output vertical error");
            assert_eq!(out.hit as u32, ow[1], "{what}: output hit");
            check_solver(&what, &words(&o[4]), &s);
            let changed: HashMap<usize, (u32, Vec<u32>, Vec<u32>)> = all
                .iter()
                .filter(|r| r[0] == "bone" && &r[1] == n && &r[2] == k)
                .map(|r| (r[3].parse().unwrap(), (hex(&r[4]), words(&r[5]), words(&r[6]))))
                .collect();
            check_pose(&what, &pose, &start, &changed);
            frames_run += 1;
            hits += out.hit as usize;
            weighted += (s.weight > 0.0) as usize;
        }
    }
    assert_eq!(frames_run, 110, "frames compared");
    assert_eq!(origins.len(), 4, "sequence origins: {origins:?}");
    assert!(rays_run > 150 && hits > 40 && weighted > 60, "rays {rays_run}, hits {hits}, weighted frames {weighted}");
}

#[test]
fn hka_pose_access_matches_the_exe() {
    let all = rows();
    let skels = skeletons(&all);
    let mut cases = 0;
    for r in all.iter().filter(|r| r[0] == "access") {
        let id = &r[1];
        let skel = &skels[&id.parse::<u32>().unwrap()];
        let p: Vec<u32> = r[2].split(',').map(|x| x.parse().unwrap()).collect();
        let (bone, prop) = (p[0] as usize, p[1] != 0);
        let mut pose = HkaPose::from_local(skel.parents.clone(), &skel.reference).unwrap();
        let last = skel.parents.len() - 1;
        pose.access_bone_model_space(last, false).unwrap();
        pose.access_bone_model_space(bone, prop).unwrap();
        let what = format!("skeleton {id} access({bone}, {prop})");
        assert_eq!((pose.model_in_sync as u32, pose.local_in_sync as u32), (p[2], p[3]), "{what}: sync bytes");
        let key = format!("{bone},{},", p[1]);
        let changed: HashMap<usize, (u32, Vec<u32>, Vec<u32>)> = all
            .iter()
            .filter(|x| x[0] == "abone" && &x[1] == id && x[2].starts_with(&key))
            .map(|x| (x[2][key.len()..].parse().unwrap(), (hex(&x[3]), words(&x[4]), words(&x[5]))))
            .collect();
        check_pose(&what, &pose, &skel.reference, &changed);
        cases += 1;
    }
    assert_eq!(cases, skels.len() * 3, "access cases");
    assert_eq!(skels.len(), 4, "skeletons in the table");
}

#[test]
fn sse_inverse_compose_matches_the_exe() {
    let all = rows();
    let mut n = 0;
    for r in all.iter().filter(|r| r[0] == "inv") {
        let io = words(&r[3]);
        let got = qs_set_mul_inverse_mul_sse(&record(&io[0..12]), &record(&io[12..24]));
        assert_eq!(record_words(&got), words(&r[4]), "0x440B50 seq {} frame,bone {}", r[1], r[2]);
        n += 1;
    }
    assert_eq!(n, 110 * 3, "0x440B50 cases");
}

#[test]
fn quaternion_routines_match_the_exe() {
    let all = rows();
    let mut n = 0;
    for r in all.iter().filter(|r| r[0] == "quat") {
        let a = words(&r[2]);
        let want = words(&r[3]);
        let got = match r[1].as_str() {
            "shortest" => quat_shortest_rotation(v4(&a[0..4]), v4(&a[4..8])),
            "damped" => quat_shortest_rotation_damped(fw(a[0]), v4(&a[1..5]), v4(&a[5..9])),
            "perpendicular" => quat_perpendicular(v4(&a[0..4])),
            k => panic!("quat row kind {k}"),
        };
        assert_eq!(bits4(got), want, "{} {:08X?}", r[1], a);
        n += 1;
    }
    assert_eq!(n, 9 * 5, "quaternion cases");
}
