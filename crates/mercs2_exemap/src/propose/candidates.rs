//! The candidate pairs of one state of the known set, each with its verdict, and the one-pair-per-function
//! rule that decides which of them a round accepts.
//!
//! A candidate comes from an order gap or from a shared unique item: a string or constant that exactly one
//! function of each build holds names the pair of those functions. Both functions must be unmatched.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::judge::{judge_positioned, Build, Known, Position, Verdict};
use super::order::{gaps, Gap, Gaps};
use super::shape::cosine;

/// One candidate pair, with the gap it lined up in (if any), its shape (if it is a shape pair) and its verdict.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub pc: u32,
    pub x: u32,
    /// The sizes of the order gap the pair sits in, when it lined up there.
    pub gap_size: Option<(usize, usize)>,
    pub shape: Option<ShapeInfo>,
    pub verdict: Verdict,
    /// The round that accepted it (0 while it is only a candidate).
    pub round: usize,
}

/// The pairs that a shared unique string or constant names, both functions unmatched.
pub fn item_pairs(pc: &Build, x: &Build, known: &Known) -> Vec<(u32, u32)> {
    let mut x_string: HashMap<&str, u32> = HashMap::new();
    let mut x_constant: HashMap<u32, u32> = HashMap::new();
    for f in &x.functions {
        for s in f.strings.iter().filter(|s| x.unique_string(s)) {
            x_string.insert(s.as_str(), f.va);
        }
        for k in f.constants.iter().filter(|k| x.unique_constant(**k)) {
            x_constant.insert(*k, f.va);
        }
    }
    let mut out = BTreeMap::new();
    for f in &pc.functions {
        if known.x_of(f.va).is_some() {
            continue;
        }
        let strings = f.strings.iter().filter(|s| pc.unique_string(s)).filter_map(|s| x_string.get(s.as_str()));
        let constants = f.constants.iter().filter(|k| pc.unique_constant(**k)).filter_map(|k| x_constant.get(k));
        for &b in strings.chain(constants) {
            if known.pc_of(b).is_none() {
                out.insert((f.va, b), ());
            }
        }
    }
    out.into_keys().collect()
}

/// The floors of the shape witness: a mutual best pair by shape inside a stretch of at most `limit`
/// functions (in the larger of its two sides), with a cosine of at least `score` and a lead of at least
/// `lead` over the second best.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeRule {
    pub score: f32,
    pub lead: f32,
    pub limit: usize,
}

/// A pair that is a mutual best by shape inside its stretch, before any floor: its cosine, its lead,
/// the index of its stretch, and the number of offsets its two functions have (the smaller count).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapePair {
    pub pc: u32,
    pub x: u32,
    pub score: f32,
    pub lead: f32,
    pub stretch: usize,
    pub stretch_len: usize,
    pub offsets: usize,
}

/// The best and the second best of each row (the best's index, the best, the second best; the second is 0
/// when the row has one entry).
fn best_two(rows: &[Vec<f32>]) -> Vec<(usize, f32, f32)> {
    rows.iter()
        .map(|row| {
            let mut best = (0usize, f32::MIN);
            let mut second = f32::MIN;
            for (j, &v) in row.iter().enumerate() {
                if v > best.1 {
                    second = best.1;
                    best = (j, v);
                } else if v > second {
                    second = v;
                }
            }
            (best.0, best.1, if second == f32::MIN { 0.0 } else { second })
        })
        .collect()
}

/// The mutual best pairs by shape inside one stretch, with a positive cosine.
fn stretch_pairs(pc: &Build, x: &Build, stretch: &Gap, index: usize) -> Vec<ShapePair> {
    let scores: Vec<Vec<f32>> = stretch
        .pc
        .iter()
        .map(|&a| stretch.x.iter().map(|&b| cosine(&pc.get(a).shape, &x.get(b).shape)).collect())
        .collect();
    let transposed: Vec<Vec<f32>> = (0..stretch.x.len()).map(|j| scores.iter().map(|row| row[j]).collect()).collect();
    let rows = best_two(&scores);
    let cols = best_two(&transposed);
    let len = stretch.pc.len().max(stretch.x.len());
    let mut out = Vec::new();
    for (i, &(j, score, second_row)) in rows.iter().enumerate() {
        let (back, _, second_col) = cols[j];
        if back != i || score <= 0.0 {
            continue;
        }
        let (a, b) = (stretch.pc[i], stretch.x[j]);
        out.push(ShapePair {
            pc: a,
            x: b,
            score,
            lead: (score - second_row).min(score - second_col),
            stretch: index,
            stretch_len: len,
            offsets: pc.get(a).shape.offsets.min(x.get(b).shape.offsets),
        });
    }
    out
}

/// The mutual best pairs by shape inside every stretch of at most `limit` functions (in the larger side).
pub fn shape_pairs(pc: &Build, x: &Build, stretches: &[Gap], limit: usize) -> Vec<ShapePair> {
    stretches
        .iter()
        .enumerate()
        .filter(|(_, s)| s.pc.len().max(s.x.len()) <= limit)
        .flat_map(|(i, s)| stretch_pairs(pc, x, s, i))
        .collect()
}

/// Every candidate of the state: the order-gap proposals, the shape pairs above the floors of `rule`, and
/// the item pairs, each judged with the position it has (shape before order, see [`Position`]).
/// Returns the order gaps and stretches too, for the tables.
pub fn candidates(pc: &Build, x: &Build, known: &Known, cap: usize, rule: ShapeRule) -> (Vec<Candidate>, Gaps) {
    let pc_free: Vec<u32> = pc.functions.iter().map(|f| f.va).filter(|&va| known.x_of(va).is_none()).collect();
    let x_free: Vec<u32> = x.functions.iter().map(|f| f.va).filter(|&vb| known.pc_of(vb).is_none()).collect();
    let order = gaps(known, &pc_free, &x_free);
    let mut lined: BTreeMap<(u32, u32), usize> = BTreeMap::new();
    for &(a, b, gap) in &order.proposals {
        lined.insert((a, b), gap);
    }
    let shaped: BTreeMap<(u32, u32), ShapePair> = shape_pairs(pc, x, &order.stretches, rule.limit)
        .into_iter()
        .filter(|p| p.score >= rule.score && p.lead >= rule.lead)
        .map(|p| ((p.pc, p.x), p))
        .collect();
    let mut keys: BTreeSet<(u32, u32)> = lined.keys().copied().collect();
    keys.extend(shaped.keys().copied());
    keys.extend(item_pairs(pc, x, known));
    let out = keys
        .into_iter()
        .map(|(a, b)| {
            let gap = lined.get(&(a, b)).map(|&i| &order.gaps[i]);
            let shape = shaped.get(&(a, b));
            let position = match (shape, gap) {
                (Some(p), _) => Position::Shape { stretch: &order.stretches[p.stretch], score: p.score, lead: p.lead },
                (None, Some(g)) => Position::Order(g),
                (None, None) => Position::None,
            };
            let verdict = judge_positioned(pc, x, known, pc.get(a), x.get(b), position, cap);
            Candidate {
                pc: a,
                x: b,
                gap_size: gap.map(|g| (g.pc.len(), g.x.len())),
                shape: shape.map(|p| ShapeInfo { score: p.score, lead: p.lead, stretch_len: p.stretch_len, offsets: p.offsets }),
                verdict,
                round: 0,
            }
        })
        .collect();
    (out, order)
}

/// The shape of a candidate's pair, when it is a shape candidate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapeInfo {
    pub score: f32,
    pub lead: f32,
    /// The larger side of its stretch.
    pub stretch_len: usize,
    /// The smaller offset count of its two functions.
    pub offsets: usize,
}

/// Which of the candidates a round accepts. A function with two candidates that both pass takes neither:
/// `conflicts` lists every such candidate.
#[derive(Debug, Default)]
pub struct Resolution {
    pub accepted: Vec<usize>,
    pub conflicts: Vec<usize>,
}

pub fn resolve(cands: &[Candidate]) -> Resolution {
    let mut pc_passing: HashMap<u32, usize> = HashMap::new();
    let mut x_passing: HashMap<u32, usize> = HashMap::new();
    for c in cands.iter().filter(|c| c.verdict.accepted()) {
        *pc_passing.entry(c.pc).or_insert(0) += 1;
        *x_passing.entry(c.x).or_insert(0) += 1;
    }
    let mut res = Resolution::default();
    for (i, c) in cands.iter().enumerate().filter(|(_, c)| c.verdict.accepted()) {
        if pc_passing[&c.pc] == 1 && x_passing[&c.x] == 1 {
            res.accepted.push(i);
        } else {
            res.conflicts.push(i);
        }
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::propose::offsets::Feature;
    use crate::propose::reading::Function;
    use crate::propose::shape::Shape;
    use std::collections::BTreeSet;

    fn function(va: u32, strings: &[&str]) -> Function {
        Function {
            va,
            name: String::new(),
            callees: vec![],
            call_sites: vec![],
            callers: vec![],
            complete: true,
            strings: strings.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>(),
            constants: BTreeSet::new(),
            counts: Default::default(),
            unread: None,
            shape: Default::default(),
            size: 0,
            thunk_target: None,
        }
    }

    const NO_SHAPE: ShapeRule = ShapeRule { score: 0.5, lead: 0.3, limit: 60 };

    #[test]
    fn a_shared_unique_string_names_a_pair_without_any_order() {
        let pc = Build::new("pc", vec![function(1, &["alpha text"]), function(2, &["beta text"])]);
        let x = Build::new("x", vec![function(10, &["beta text"]), function(11, &["alpha text"])]);
        let (cands, _) = candidates(&pc, &x, &Known::new(vec![]), 8, NO_SHAPE);
        let pairs: Vec<(u32, u32)> = cands.iter().map(|c| (c.pc, c.x)).collect();
        assert_eq!(pairs, vec![(1, 11), (2, 10)]);
        assert!(cands.iter().all(|c| c.gap_size.is_none() && c.verdict.counting.len() == 1));
    }

    #[test]
    fn a_string_held_twice_in_one_build_names_no_pair() {
        let pc = Build::new("pc", vec![function(1, &["dup text"]), function(2, &["dup text"])]);
        let x = Build::new("x", vec![function(10, &["dup text"])]);
        assert!(item_pairs(&pc, &x, &Known::new(vec![])).is_empty());
    }

    #[test]
    fn a_function_with_two_passing_candidates_takes_neither() {
        let mk = |pc: u32, x: u32| Candidate {
            pc,
            x,
            gap_size: None,
            shape: None,
            verdict: Verdict {
                counting: vec![
                    super::super::judge::Support { kind: super::super::judge::Kind::String, detail: "a".into(), origin: None },
                    super::super::judge::Support { kind: super::super::judge::Kind::String, detail: "b".into(), origin: None },
                ],
                ..Default::default()
            },
            round: 0,
        };
        let cands = vec![mk(1, 10), mk(1, 11), mk(2, 12)];
        let res = resolve(&cands);
        assert_eq!(res.accepted, vec![2]);
        assert_eq!(res.conflicts, vec![0, 1], "both candidates of pc 1 are listed");
    }

    fn shaped(va: u32, offset: u32) -> Function {
        let mut f = function(va, &[]);
        f.shape = Shape { weights: vec![(Feature::Offset(offset), 1.0)], offsets: 1 };
        f
    }

    #[test]
    fn a_shape_pair_in_an_unequal_stretch_is_a_candidate_and_a_stretch_over_the_limit_is_not() {
        // Known (1,10) and (5,30) agree. Between them: pc 2 and 3, x 20. Sizes differ, so no order line-up.
        let pc = Build::new("pc", vec![shaped(1, 9), shaped(2, 4), shaped(3, 8), shaped(5, 9)]);
        let x = Build::new("x", vec![shaped(10, 9), shaped(20, 4), shaped(30, 9)]);
        let known = Known::new(vec![(1, 10), (5, 30)]);
        let rule = ShapeRule { score: 0.5, lead: 0.3, limit: 60 };
        let (cands, _) = candidates(&pc, &x, &known, 8, rule);
        let shape_pairs: Vec<(u32, u32)> = cands.iter().filter(|c| c.shape.is_some()).map(|c| (c.pc, c.x)).collect();
        assert_eq!(shape_pairs, vec![(2, 20)]);
        assert!(cands.iter().all(|c| c.gap_size.is_none()), "no equal gap here");
        let (none, _) = candidates(&pc, &x, &known, 8, ShapeRule { score: 0.5, lead: 0.3, limit: 1 });
        assert!(none.iter().all(|c| c.shape.is_none()), "a stretch of 2 over a limit of 1 is not looked in");
    }
}
