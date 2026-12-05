//! Gate A7: `mercs2_anim::foot_select::frame` (the update cadence of `FUN_00694D80` → `FUN_00694320` → `FUN_006945C0` /
//! `FUN_00694AE0`, the request sort `0x696E50`, the walk that lists records into `0xDF9F18`), [`AnimCpuCap`] (the jobs'
//! skip at `0x695B19` / `0x695D2B`) and [`elapsed_ms`] (`0x694CD0`) against the exe's bytes run in the notes emulator
//! ([`a7_cadence_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/npc_actors/gates/a7_cadence_emu.py))
//! on `20261021_chris-jacobs-mid-mission.dmp`: its 149 `BoneControllerRuntime` records over 31 frames, and eleven
//! constructed cases (ties, `+0x49`, `+0x4C`, ragdoll, timer, `LodTickFormat 0`, dt 0, the briefing mode with and without an
//! anchor, NaN distances, and the divide past the LOD table, a fault at `0x694920`).
//!
//! The table (`gate_data/a7/a7_cadence_mid_mission.tsv`, numbers only) holds each case's records before the first frame,
//! the world values the exe read at its branch points each frame, and what it left: the records it changed, the sorted
//! request list, the candidate list and the listed records. Every word is compared; a record without an `out` row must be
//! unchanged.

use mercs2_anim::foot_select::{elapsed_ms, frame, AnimCpuCap, Briefing, CadenceConfig, CadenceRecord, DistanceRecord, RecordReads, Tunables};
use std::collections::BTreeMap;

fn table() -> Vec<Vec<String>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/a7/a7_cadence_mid_mission.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(|l| l.split('\t').map(str::to_string).collect()).collect()
}

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.strip_prefix("0x").unwrap_or(s), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn dec<T: std::str::FromStr>(s: &str) -> T
where
    T::Err: std::fmt::Debug,
{
    s.parse().unwrap_or_else(|e| panic!("{s:?}: {e:?}"))
}

/// An `in` / `out` row's fields after `slot entity`: count24 rebuilt +4C +54 +58 +5C flags timer +68 +6C +70.
fn record(entity: u32, f: &[String]) -> CadenceRecord {
    CadenceRecord {
        entity,
        controller_count: dec(&f[0]),
        rebuilt: dec::<u8>(&f[1]) != 0,
        handoff: dec(&f[2]),
        update_tick: dec(&f[3]),
        sample_tick: dec(&f[4]),
        pending: dec(&f[5]),
        flags: dec(&f[6]),
        timer: f32::from_bits(hex(&f[7])),
        phase: dec(&f[8]),
        accumulated: f32::from_bits(hex(&f[9])),
        handoff_value: hex(&f[10]),
    }
}

/// An `rd` row's fields after `slot entity`: claimed anim vgate layer dist rider link pos (`x` = not read).
fn reads(f: &[String]) -> RecordReads {
    let opt = |s: &str| if s == "x" || s == "none" || s == "null" { None } else { Some(hex(s)) };
    RecordReads {
        claimed: opt(&f[0]).is_some_and(|v| v != 0),
        animation_state: opt(&f[1]),
        vehicle_gate: opt(&f[2]).map(|v| v != 0),
        human_layer: opt(&f[3]),
        distance: (f[4] != "x").then(|| {
            let p: Vec<&str> = f[4].split('/').collect();
            DistanceRecord { flags: dec(p[0]), field_34_set: p[1] == "1", value: f32::from_bits(hex(p[2])) }
        }),
        rider_word: opt(&f[5]),
        handoff_to: opt(&f[6]),
        position: (f[7] != "x" && f[7] != "none").then(|| {
            let p: Vec<f32> = f[7].split(',').map(|w| f32::from_bits(hex(w))).collect();
            [p[0], p[1], p[2]]
        }),
    }
}

const NO_READS: RecordReads = RecordReads {
    claimed: false,
    animation_state: None,
    vehicle_gate: None,
    human_layer: None,
    distance: None,
    rider_word: None,
    handoff_to: None,
    position: None,
};

#[derive(Default)]
struct Case {
    /// frame → cfg fields (dt ticks briefing frame_ticks ax ay az)
    cfg: BTreeMap<u32, Vec<String>>,
    /// slot → (entity, record) before frame 0
    input: BTreeMap<u32, CadenceRecord>,
    /// (frame, slot) → reads
    rd: BTreeMap<(u32, u32), RecordReads>,
    /// (frame, slot) → record after
    out: BTreeMap<(u32, u32), CadenceRecord>,
    req: BTreeMap<u32, Vec<(i32, u32)>>,
    cand: BTreeMap<u32, Vec<(u32, u32)>>,
    list: BTreeMap<u32, Vec<u32>>,
    fault: Option<(u32, u32)>,
}

fn cases(rows: &[Vec<String>]) -> BTreeMap<String, Case> {
    let mut cases: BTreeMap<String, Case> = BTreeMap::new();
    for r in rows {
        if !matches!(r[0].as_str(), "cfg" | "in" | "rd" | "out" | "req" | "cand" | "list" | "fault") {
            continue;
        }
        let c = cases.entry(r[1].clone()).or_default();
        let frame: u32 = dec(&r[2]);
        match r[0].as_str() {
            "cfg" => {
                c.cfg.insert(frame, r[3..].to_vec());
            }
            "in" => {
                c.input.insert(dec(&r[3]), record(hex(&r[4]), &r[5..]));
            }
            "rd" => {
                c.rd.insert((frame, dec(&r[3])), reads(&r[5..]));
            }
            "out" => {
                c.out.insert((frame, dec(&r[3])), record(hex(&r[4]), &r[5..]));
            }
            "req" => c.req.entry(frame).or_default().push((dec(&r[4]), hex(&r[5]))),
            "cand" => c.cand.entry(frame).or_default().push((hex(&r[4]), hex(&r[5]))),
            "list" => c.list.entry(frame).or_default().push(hex(&r[4])),
            "fault" => c.fault = Some((hex(&r[3]), hex(&r[4]))),
            _ => unreachable!(),
        }
    }
    cases
}

/// One case run through the port frame by frame: the requests, the candidates, the listed records and every record word
/// equal the exe's. Returns the port's request lists per frame.
fn replay(name: &str, c: &Case) -> Vec<Vec<(i32, u32)>> {
    let slots: Vec<u32> = c.input.keys().copied().collect();
    let mut recs: Vec<CadenceRecord> = c.input.values().copied().collect();
    let mut rd: Vec<RecordReads> = vec![NO_READS; slots.len()];
    let t = Tunables::default();
    let mut all = Vec::new();
    for (&f, cfg) in &c.cfg {
        for (i, s) in slots.iter().enumerate() {
            if let Some(r) = c.rd.get(&(f, *s)) {
                rd[i] = *r;
            }
        }
        let dt = f32::from_bits(hex(&cfg[0]));
        let ticks = hex(&cfg[1]);
        let briefing = (cfg[2] == "1").then(|| Briefing {
            anchor: (cfg[4] != "x").then(|| [f32::from_bits(hex(&cfg[4])), f32::from_bits(hex(&cfg[5])), f32::from_bits(hex(&cfg[6]))]),
        });
        let config = CadenceConfig { frame_ticks: cfg[3] != "0", ..CadenceConfig::shipped() };
        let before = recs.clone();
        let got = frame(&mut recs, &rd, dt, ticks, briefing, &config, &t);
        if let Some((pc, entity)) = c.fault {
            let e = got.expect_err(name);
            assert!(e.starts_with(&format!("0x{pc:06X}:")) && e.contains(&format!("0x{entity:08X}")), "{name}: {e}");
            return all;
        }
        let got = got.unwrap_or_else(|e| panic!("{name} frame {f}: {e}"));
        assert_eq!(got.requests, c.req.get(&f).cloned().unwrap_or_default(), "{name} frame {f}: requests");
        let cand: Vec<(u32, u32)> = got.selection.list().iter().map(|&(e, k)| (e, k.to_bits())).collect();
        assert_eq!(cand, c.cand.get(&f).cloned().unwrap_or_default(), "{name} frame {f}: candidates");
        assert_eq!(got.listed, c.list.get(&f).cloned().unwrap_or_default(), "{name} frame {f}: listed");
        for (i, s) in slots.iter().enumerate() {
            // a record without an `out` row is one the exe left unchanged
            let want = c.out.get(&(f, *s)).unwrap_or(&before[i]);
            assert_eq!(recs[i].timer.to_bits(), want.timer.to_bits(), "{name} frame {f} slot {s}: timer");
            assert_eq!(recs[i].accumulated.to_bits(), want.accumulated.to_bits(), "{name} frame {f} slot {s}: +0x6C");
            assert_eq!(recs[i], *want, "{name} frame {f} slot {s}");
        }
        all.push(got.requests);
    }
    all
}

#[test]
fn a7_the_cadence_equals_the_exes() {
    let rows = table();
    let cases = cases(&rows);
    assert_eq!(cases.len(), 13, "{:?}", cases.keys().collect::<Vec<_>>());
    assert_eq!(cases["sweep"].cfg.len(), 31);
    let mut frames = 0;
    for (name, c) in &cases {
        assert_eq!(c.input.len(), 149, "{name}: the capture's BoneControllerRuntime records");
        frames += replay(name, c).len();
    }
    assert_eq!(frames, 31 + 11, "the sweep's 31 frames and the eleven single-frame cases (the fault case returns none)");
    // the cases reach what they construct
    assert!(cases["rebuilt"].req[&0].iter().filter(|r| r.0 == 1).count() >= 46, "every live human requests at priority 1");
    assert!(cases["briefing"].cfg[&0][4] != "x" && cases["brief_null"].cfg[&0][4] == "x");
    assert!(cases["ties"].req[&0].windows(2).any(|w| w[0].0 == w[1].0), "tied priorities");
    let handed = cases["handoff"].out.values().filter(|r| r.handoff == 2).count();
    println!("A7: 149 records, 13 cases, {frames} frames equal the exe's; {handed} records received a +0x70 hand-off");
}

/// Negative control: the request order is the exe's quicksort, not a stable sort. The requests are made in pool slot order,
/// so a stable sort of them by priority keeps slot order within a priority; in `mixed` the exe's order of tied requests is
/// another. (In the capture's own frames and in `ties` the two orders happen to agree.)
#[test]
fn a7_a_stable_request_sort_is_not_the_exes() {
    let cases = cases(&table());
    let c = &cases["mixed"];
    let slot_of: BTreeMap<u32, u32> = c.input.iter().map(|(s, r)| (r.entity, *s)).collect();
    let want = &c.req[&0];
    let mut stable = want.clone();
    stable.sort_by_key(|r| (r.0, slot_of[&r.1]));
    assert_ne!(stable, *want, "the exe's order of tied requests is a stable sort's: the gate would not tell them apart");
}

#[test]
fn a7_the_job_skip_and_the_clock_equal_the_exes() {
    let rows = table();
    let (mut skips, mut clocks) = (0, 0);
    for r in &rows {
        match r[0].as_str() {
            "skip" => {
                let cap = AnimCpuCap { enabled: r[3] == "1", ..AnimCpuCap::shipped() };
                let main = r[2] == "0";
                let (us, es) = (f32::from_bits(hex(&r[4])), f32::from_bits(hex(&r[5])));
                let got = match hex(&r[1]) {
                    0x695B00 => cap.update_skips(main, us),
                    0x695D10 => cap.evaluate_skips(main, us, es),
                    j => panic!("job 0x{j:08X}"),
                };
                assert_eq!(got, r[6] == "1", "{r:?}");
                skips += 1;
            }
            "clock" => {
                let got = elapsed_ms(dec(&r[1]), dec(&r[2]), dec(&r[3])).unwrap_or_else(|e| panic!("{e}"));
                assert_eq!(got.to_bits(), hex(&r[4]), "{r:?}");
                clocks += 1;
            }
            _ => {}
        }
    }
    assert_eq!((skips, clocks), (56, 10));
}
