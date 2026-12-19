//! Table gate of the ball-and-socket chain ([`super::chain`]) against the exe's own bytes.
//!
//! `gate_data/chain/chain.tsv` is written by `w1_chain_tr.py gate` (the project's `handoff/parity/ws-release1/`), which
//! runs buildJacobian `0x8E8EA0`, the solver `0xA2F840` and the export `0xA3CE20` in the notes emulator on the flying-winch
//! capture's cable (the chain instance `0x1D803800`, its first 3, 4 or 5 entities or all 33), with the new-game capture's
//! query and solver info. Each body's accumulator is the exe's `0x8EDCF0` over the entity, moved at random in the
//! seeded rows (`tr.jitter`); two rows draw the pivots together (maxErrorDistance under the links' errors), one runs a
//! large cfm. Every row ran twice, under two fills of the stack and the unwritten bytes, with equal outputs.
//!
//! Columns: capture, entities, seed, data overrides, accumulators (32 words a body), transforms (16), links (8 a
//! link), data `+0x24..+0x34`, the schema the build wrote (from the opcode-1 header), the accumulators after the solve
//! and the export, elemTemp, the runtime.

use super::chain::{build_chain, BallSocketChain, ChainBody, ChainInstance, ChainLink, ChainSchema};
use super::joint_gate::{accumulator, accumulator_words, captured_step, words};
use super::slab::Slab;
use super::solver::{export, solve, Accumulator, ExportTargets, QueryIn, SchemaRecord};

const TABLE: &str = include_str!("gate_data/chain/chain.tsv");

fn f(w: u32) -> f32 {
    f32::from_bits(w)
}

/// The 0x1B record as the exe lays it out from its header (`0xA25240`): the header, the rows, the blocks, the n + 1
/// solve vectors (zero after the build), the accumulator offsets (0x80 an accumulator), zero to the record's size.
fn record_words(c: &ChainSchema) -> Vec<u32> {
    let n = c.rows.len();
    let size = (n * 0x134 + 0x33) & !0xF;
    let mut w = vec![(n as u32) << 16 | 0x1B, size as u32, c.tau.to_bits(), c.damping.to_bits()];
    for rows in &c.rows {
        for r in rows {
            w.extend([r.lin[0], r.lin[1], r.lin[2], r.rhs, r.ang_a[0], r.ang_a[1], r.ang_a[2], r.inv_k, r.ang_b[0], r.ang_b[1], r.ang_b[2], r.k].map(f32::to_bits));
        }
    }
    for b in &c.blocks {
        for m in [&b.coupling, &b.inverse, &b.factor] {
            w.extend(m.iter().flatten().map(|x| x.to_bits()));
        }
    }
    w.extend(std::iter::repeat_n(0, 4 * (n + 1)));
    w.extend(c.accumulators.iter().map(|&k| 0x80 * k as u32));
    w.resize(size / 4, 0);
    w
}

/// Every row: the build's record word for word, the accumulators, elemTemp and the runtime after the solve and the
/// export, bit for bit.
#[test]
fn the_chain_builds_solves_and_exports_as_the_exe() {
    let (world, step) = captured_step();
    let q = QueryIn::new(&world.solver_info, &step);
    let mut rows = 0;
    for line in TABLE.lines() {
        let r: Vec<&str> = line.split('\t').collect();
        let n: usize = r[1].parse().expect("entities");
        let (accs, xfs, links, data) = (words(r[4]), words(r[5]), words(r[6]), words(r[7]));
        let mut acc = vec![Accumulator::fixed()];
        acc.extend((0..n).map(|k| accumulator(&accs[32 * k..32 * k + 32])));
        let chain = BallSocketChain {
            links: (0..n - 1).map(|i| ChainLink { pivot_a: [0, 1, 2].map(|k| f(links[8 * i + k])), pivot_b: [0, 1, 2].map(|k| f(links[8 * i + 4 + k])) }).collect(),
            tau: f(data[0]),
            damping: f(data[1]),
            cfm: f(data[2]),
            max_error_distance: f(data[3]),
        };
        let bodies: Vec<ChainBody> = (0..n)
            .map(|k| {
                let x = &xfs[16 * k..16 * k + 16];
                let col = |o: usize| [f(x[o]), f(x[o + 1]), f(x[o + 2]), f(x[o + 3])];
                ChainBody { index: k + 1, accumulator: &acc[k + 1], rotation: [col(0), col(4), col(8)], translation: col(12) }
            })
            .collect();
        let mut chains = Slab::default();
        let handle = chains.insert(ChainInstance::new((0..n).collect(), chain.clone(), 1));
        let built = build_chain(&chain, handle, &q, &bodies);
        drop(bodies);
        let exe = words(r[8]);
        let ours = record_words(&built);
        let first = ours.iter().zip(&exe[4..]).position(|(a, b)| a != b);
        assert!(first.is_none() && ours.len() == exe.len() - 4, "row {rows} ({} {} {} {}): the 0x1B record differs first at word {first:?} of {} (ours {:08X?}, the exe's {:08X?})", r[0], r[1], r[2], r[3], ours.len(), first.map(|k| &ours[k..(k + 4).min(ours.len())]), first.map(|k| &exe[4 + k..(4 + k + 4).min(exe.len())]));
        let schema = vec![SchemaRecord::BallSocketChain(Box::new(built))];
        let mut elem = vec![0.0f32; schema.iter().map(SchemaRecord::elem_temps).sum()];
        solve(&world.solver_info, &step, &schema, &mut acc, &mut elem);
        export(&world.solver_info, &step, &elem, &schema, &acc, ExportTargets { managers: &mut Slab::default(), joints: &mut Slab::default(), chains: &mut chains });
        let after = words(r[9]);
        for k in 0..n {
            let got: Vec<u32> = accumulator_words(&acc[k + 1]).collect();
            assert_eq!(got, after[32 * k + 4..32 * k + 32], "row {rows}: accumulator {}", k + 1);
        }
        assert_eq!(elem.iter().map(|x| x.to_bits()).collect::<Vec<_>>(), words(r[10]), "row {rows}: elemTemp");
        assert_eq!(chains[handle].runtime.iter().map(|x| x.to_bits()).collect::<Vec<_>>(), words(r[11]), "row {rows}: runtime");
        rows += 1;
    }
    println!("[chain] {rows} rows");
    assert_eq!(rows, 8);
}
