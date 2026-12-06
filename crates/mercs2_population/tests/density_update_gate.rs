//! Gate P1: [`density_update`] (`FUN_005051A0` and its dispatchers `0x509680` / `0x509700` / `0x5098E0` / `0x509C50` /
//! `0x509620` / `0x509490` / `0x5091E0` / `0x509240` / `0x509380` / `0x5093E0`) against the exe's bytes run in the notes
//! emulator ([`p1_density_update_emu.py`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/population_spawner/gates/p1_density_update_emu.py))
//! on `20261103_new-game-first-mission-start.dmp` and `20261021_chris-jacobs-mid-mission.dmp`, over 200-frame sweeps
//! and constructed cases (player modes 0 / 2 / 7 / 8, the flag both ways, `band` and `range` at their bounds and NaN,
//! a NaN crowd value, `[0xED27B4]` set (case `vehicles_off`, which drops the people demand), a surplus, a deficit past 10, two and three players, the trickle cursor wrapping).
//!
//! The table (`gate_data/p1_density_update.tsv`, numbers only) holds each case's inputs and state before frame 0, every
//! call the exe made to the placer `FUN_00508D90` (site, list slot, count, flags, float, `xmm4`, the byte, the game LCG at
//! the call, and what the placer returned), and the state after each frame. Case `ng_real` ran the exe's own placer
//! (the new-game lists are empty, so it returned 0 for every call); the others answered from a script. Every word is
//! compared: each call in order, the 45 state words, the flag `[0x1175D70]` and the LCG after every frame.

use mercs2_core::random::Lcg;
use mercs2_population::{density_update, AmbientPlacer, DensityInputs, DensityState, PlaceRequest};
use std::collections::VecDeque;

fn table() -> Vec<Vec<String>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/p1_density_update.tsv");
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

/// One recorded call: the request, the LCG at the call, what the placer returned.
#[derive(Debug)]
struct Call {
    frame: usize,
    req: PlaceRequest,
    rng: u32,
    ret: i32,
}

/// Answers each call with the recorded return after checking it is the recorded call.
struct Replay {
    case: String,
    frame: usize,
    calls: VecDeque<Call>,
}

impl AmbientPlacer for Replay {
    fn place(&mut self, req: &PlaceRequest, rng: &mut Lcg) -> Result<i32, String> {
        let want = self.calls.pop_front().ok_or_else(|| format!("{} frame {}: an extra call {req:?}", self.case, self.frame))?;
        let same = want.frame == self.frame
            && want.req.site == req.site
            && want.req.slot == req.slot
            && want.req.count == req.count
            && want.req.flags == req.flags
            && want.req.gate.to_bits() == req.gate.to_bits()
            && want.req.reach.to_bits() == req.reach.to_bits()
            && want.req.individual == req.individual
            && want.rng == rng.state;
        if !same {
            return Err(format!(
                "{} frame {}: call {req:?} at LCG 0x{:08X}, the exe's was {want:?}",
                self.case, self.frame, rng.state
            ));
        }
        Ok(want.ret)
    }
}

struct Case {
    name: String,
    frames: usize,
    inputs: DensityInputs,
    state: DensityState,
    rng: u32,
    calls: VecDeque<Call>,
    /// After each frame: the flag, the LCG, the 45 words.
    outs: Vec<(bool, u32, [u32; 45])>,
}

fn cases() -> Vec<Case> {
    let mut out: Vec<Case> = Vec::new();
    let mut words = [0u32; 45];
    for r in table() {
        match r[0].as_str() {
            "case" => {
                out.push(Case {
                    name: r[1].clone(),
                    frames: dec(&r[3]),
                    inputs: DensityInputs {
                        players: 0,
                        focus: 0,
                        desired_vehicles: [0; 3],
                        desired_people: [0; 3],
                        live_vehicles: 0,
                        live_people: 0,
                        mode: [0; 3],
                        range: [0.0; 3],
                        band: [0.0; 3],
                        crowd: 0.0,
                        people_off: 0,
                        dt: 0.0,
                    },
                    state: DensityState::default(),
                    rng: 0,
                    calls: VecDeque::new(),
                    outs: Vec::new(),
                });
            }
            "in" => {
                let c = out.last_mut().expect("an in row after its case row");
                assert_eq!(c.name, r[1]);
                let f = &r[2..];
                let ints = |i: usize| [dec::<i32>(&f[i]), dec(&f[i + 1]), dec(&f[i + 2])];
                let floats = |i: usize| [f32::from_bits(hex(&f[i])), f32::from_bits(hex(&f[i + 1])), f32::from_bits(hex(&f[i + 2]))];
                c.inputs = DensityInputs {
                    players: dec(&f[0]),
                    focus: dec(&f[1]),
                    // the table's columns: [0xED55C8 + 4i], [0xED55B0 + 4i], [0x17610C4], [0x175D8B0]
                    desired_vehicles: ints(2),
                    desired_people: ints(5),
                    live_vehicles: dec(&f[8]),
                    live_people: dec(&f[9]),
                    mode: ints(10),
                    range: floats(13),
                    band: floats(16),
                    crowd: f32::from_bits(hex(&f[19])),
                    people_off: dec(&f[20]),
                    dt: f32::from_bits(hex(&f[21])),
                };
                for (i, w) in words.iter_mut().enumerate() {
                    *w = hex(&f[24 + i]);
                }
                c.state = DensityState::from_words(&words, dec::<u32>(&f[22]) != 0);
                c.rng = hex(&f[23]);
            }
            "req" => {
                let c = out.last_mut().expect("a req row after its case row");
                assert_eq!(c.name, r[1]);
                c.calls.push_back(Call {
                    frame: dec(&r[2]),
                    req: PlaceRequest {
                        site: hex(&r[4]),
                        slot: dec(&r[5]),
                        count: dec(&r[6]),
                        flags: dec(&r[7]),
                        gate: f32::from_bits(hex(&r[8])),
                        reach: f32::from_bits(hex(&r[9])),
                        individual: dec::<u8>(&r[10]) != 0,
                    },
                    rng: hex(&r[11]),
                    ret: dec(&r[12]),
                });
            }
            "out" => {
                let c = out.last_mut().expect("an out row after its case row");
                assert_eq!(c.name, r[1]);
                assert_eq!(dec::<usize>(&r[2]), c.outs.len(), "{}: out rows in frame order", c.name);
                for d in &r[5..] {
                    let (i, w) = d.split_once('=').unwrap_or_else(|| panic!("{d:?}"));
                    words[dec::<usize>(i)] = hex(w);
                }
                c.outs.push((dec::<u32>(&r[3]) != 0, hex(&r[4]), words));
            }
            other => panic!("unknown row {other:?}"),
        }
    }
    out
}

#[test]
fn density_update_matches_the_exe() {
    let cases = cases();
    assert_eq!(cases.len(), 36, "the table's cases");
    let mut total_calls = 0;
    for c in cases {
        assert_eq!(c.outs.len(), c.frames, "{}", c.name);
        total_calls += c.calls.len();
        let mut st = c.state;
        let mut rng = Lcg::new(c.rng);
        let mut placer = Replay { case: c.name.clone(), frame: 0, calls: c.calls };
        for (frame, (sparse, lcg, words)) in c.outs.iter().enumerate() {
            placer.frame = frame;
            density_update(&c.inputs, &mut st, &mut rng, &mut placer).unwrap_or_else(|e| panic!("{e}"));
            assert!(placer.calls.front().is_none_or(|n| n.frame > frame), "{} frame {frame}: the exe made more calls: {:?}", c.name, placer.calls.front());
            assert_eq!(st.sparse, *sparse, "{} frame {frame}: flag 0x1175D70", c.name);
            assert_eq!(rng.state, *lcg, "{} frame {frame}: LCG 0xDFCBAC", c.name);
            let got = st.to_words();
            for i in 0..45 {
                assert_eq!(got[i], words[i], "{} frame {frame}: word 0x{:08X}", c.name, 0x198D910 + 4 * i);
            }
        }
        assert!(placer.calls.is_empty(), "{}: calls left over", c.name);
    }
    assert_eq!(total_calls, 3066, "the table's placer calls");
}

/// The new-game frame as the exe ran it, its own placer included: two vehicles and two people wanted, none live, the
/// flag set (2 < 10, 2 < 5), player mode 6, so `0x509C50` asks five times and the trickle four, all from empty lists.
#[test]
fn the_new_game_frame_asks_and_places_nothing() {
    let c = cases().into_iter().find(|c| c.name == "ng_real").expect("case ng_real");
    assert_eq!((c.inputs.desired_vehicles[0], c.inputs.desired_people[0], c.inputs.live_vehicles, c.inputs.mode[0]), (2, 2, 0, 6));
    let sites: Vec<u32> = c.calls.iter().map(|k| k.req.site).collect();
    assert_eq!(sites, [0x509DA1, 0x509DC4, 0x509E14, 0x509E61, 0x509EBA, 0x509576, 0x509576, 0x509576, 0x509576]);
    assert!(c.calls.iter().all(|k| k.ret == 0));
    assert!(c.outs[0].0, "flag 0x1175D70 set");
}
