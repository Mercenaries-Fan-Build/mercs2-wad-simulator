//! Growing the known set: each round accepts the candidates [`resolve`] allows, they join the known set,
//! and the next round works from the enlarged set. The loop stops at the first round that accepts nothing.
//! Each round that runs accepts at least one pair, and each accepted pair takes one unmatched function of
//! each build out of play, so the loop ends.

use super::candidates::{candidates, resolve, Candidate, ShapeRule};
use super::judge::{Build, Known};

/// The result of growing from a starting set of known pairs.
pub struct Grown {
    /// The accepted pairs, each with the round that accepted it.
    pub accepted: Vec<Candidate>,
    /// The candidates that passed but shared a function with another passing candidate, per round.
    pub conflicts: Vec<Candidate>,
    /// How many pairs each round accepted.
    pub per_round: Vec<usize>,
    /// Every candidate of the first round, with its verdict.
    pub first: Vec<Candidate>,
}

/// Grow from `start` with the hub cap `cap` and the shape floors `rule`.
pub fn grow(pc: &Build, x: &Build, start: &[(u32, u32)], cap: usize, rule: ShapeRule) -> Grown {
    let mut pairs = start.to_vec();
    let mut grown = Grown { accepted: Vec::new(), conflicts: Vec::new(), per_round: Vec::new(), first: Vec::new() };
    loop {
        let round = grown.per_round.len() + 1;
        let (cands, _) = candidates(pc, x, &Known::new(pairs.clone()), cap, rule);
        if round == 1 {
            grown.first = cands.clone();
        }
        let res = resolve(&cands);
        for &i in &res.conflicts {
            let mut c = cands[i].clone();
            c.round = round;
            grown.conflicts.push(c);
        }
        if res.accepted.is_empty() {
            break;
        }
        for &i in &res.accepted {
            let mut c = cands[i].clone();
            c.round = round;
            pairs.push((c.pc, c.x));
            grown.accepted.push(c);
        }
        grown.per_round.push(res.accepted.len());
    }
    grown
}
