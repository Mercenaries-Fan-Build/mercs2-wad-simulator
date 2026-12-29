//! The shape witness measured on held-out pairs.
//!
//! Round 1 of each hold-out gives every shape candidate (a mutual best by shape inside a stretch, with any
//! floor): its cosine, lead, stretch length, offset count, whether an item or a telling call also holds, and
//! its outcome against the hidden truth. The floors are chosen on the hold-outs that hide half `A` of the
//! known pairs, by the objective `right - 19 * wrong` (a wrong decision costs as much as nineteen right ones, so a
//! floor pays only where its decisions are at least 95% right; the largest objective wins, ties to more right
//! decisions). The tables are written for half
//! `A` and for half `B`; the growing runs use the chosen floors and report on `B` ([`super::measure::run`]).
//!
//! A decision counts as "shape and item" or "shape and call" when the item or the call holds too; "shape
//! alone" has neither. The rule accepts only the first two (a pair needs a second witness).

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use super::candidates::{candidates, ShapeRule};
use super::judge::{Build, Known, Kind};
use super::measure::{hidden_of, outcome, Outcome};
use super::reading::Function;
use crate::Error;

/// The floors searched: every combination of these, the best objective on half `A` is chosen.
pub const SCORES: [f32; 8] = [0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8];
pub const LEADS: [f32; 7] = [0.0, 0.02, 0.05, 0.1, 0.15, 0.2, 0.3];
pub const LIMITS: [usize; 7] = [10, 20, 40, 60, 100, 200, 400];
/// The rule round 1 collects under: every mutual best up to the largest limit of [`LIMITS`].
pub const COLLECT_RULE: ShapeRule = ShapeRule { score: 0.0, lead: 0.0, limit: 400 };
/// The cost of one wrong decision in right ones (19: a 95% precision breaks even).
pub const WRONG_COST: i64 = 19;

/// One shape candidate of one hold-out's round 1.
#[derive(Clone, Copy, Debug)]
pub struct Decision {
    pub holdout: usize,
    pub pc: u32,
    pub x: u32,
    pub score: f32,
    pub lead: f32,
    pub stretch_len: usize,
    /// The smaller offset count of its two functions.
    pub offsets: usize,
    pub with_item: bool,
    pub with_call: bool,
    pub outcome: Outcome,
}

/// The decisions one hold-out's round 1 gives, against its hidden truth.
fn one_holdout(pc: &Build, x: &Build, known_pairs: &[(u32, u32)], pool: &[(u32, u32)], h: usize, cap: usize) -> Vec<Decision> {
    let hidden = hidden_of(pool, h);
    let hidden_set: HashSet<(u32, u32)> = hidden.iter().copied().collect();
    let known0: Vec<(u32, u32)> = known_pairs.iter().copied().filter(|p| !hidden_set.contains(p)).collect();
    let truth: HashMap<u32, u32> = hidden.iter().copied().collect();
    let truth_back: HashMap<u32, u32> = hidden.iter().map(|&(a, b)| (b, a)).collect();
    let (cands, _) = candidates(pc, x, &Known::new(known0), cap, COLLECT_RULE);
    cands
        .iter()
        .filter_map(|c| {
            let shape = c.shape?;
            Some(Decision {
                holdout: h,
                pc: c.pc,
                x: c.x,
                score: shape.score,
                lead: shape.lead,
                stretch_len: shape.stretch_len,
                offsets: shape.offsets,
                with_item: c.verdict.counting.iter().any(|s| matches!(s.kind, Kind::String | Kind::Constant)),
                with_call: c.verdict.counting.iter().any(|s| s.kind == Kind::Call),
                outcome: outcome(c.pc, c.x, &truth, &truth_back),
            })
        })
        .collect()
}

/// The round-1 decisions of `holdouts` hold-outs of `pool`, collected on worker threads. The workers hand
/// their chunks back in order, so the result is the same on every run.
pub fn round_one(pc: &Build, x: &Build, known_pairs: &[(u32, u32)], pool: &[(u32, u32)], holdouts: usize, cap: usize) -> Result<Vec<Decision>, Error> {
    let hs: Vec<usize> = (0..holdouts).collect();
    if hs.is_empty() {
        return Ok(Vec::new());
    }
    let threads = std::thread::available_parallelism().map_err(|e| Error::new(format!("available_parallelism: {e}")))?.get();
    let per = hs.len().div_ceil(threads);
    std::thread::scope(|scope| {
        let handles: Vec<_> = hs
            .chunks(per)
            .map(|chunk| scope.spawn(move || chunk.iter().flat_map(|&h| one_holdout(pc, x, known_pairs, pool, h, cap)).collect::<Vec<_>>()))
            .collect();
        let mut out = Vec::new();
        for handle in handles {
            out.extend(handle.join().map_err(|_| Error::new("a round-one worker panicked"))?);
        }
        Ok(out)
    })
}

/// Whether a decision counts as accepted under a rule's floors (a second witness is still needed).
fn passes(d: &Decision, rule: ShapeRule) -> bool {
    d.score >= rule.score && d.lead >= rule.lead && d.stretch_len <= rule.limit
}

/// One floor combination's count on the decisions with a second witness.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridRow {
    pub rule: ShapeRule,
    pub decisions: usize,
    pub right: usize,
    pub wrong: usize,
    pub objective: i64,
}

/// The chosen floors, their grid, and the objective they reach on half `A`.
#[derive(Clone, Debug)]
pub struct Choice {
    pub rule: ShapeRule,
    pub row: GridRow,
    pub grid: Vec<GridRow>,
}

/// Search the floor grid on the decisions of half `A`. Refuses when no combination decides anything.
pub fn choose(decisions: &[Decision]) -> Result<Choice, Error> {
    let mut grid = Vec::new();
    for &score in &SCORES {
        for &lead in &LEADS {
            for &limit in &LIMITS {
                let rule = ShapeRule { score, lead, limit };
                grid.push(grid_row(decisions, rule));
            }
        }
    }
    let row = grid
        .iter()
        .copied()
        .filter(|r| r.decisions > 0)
        .fold(None, |best: Option<GridRow>, r| match best {
            Some(b) if (b.objective, b.right) >= (r.objective, r.right) => Some(b),
            _ => Some(r),
        })
        .ok_or_else(|| Error::new("no shape decision with a second witness on half A: the floors cannot be chosen"))?;
    Ok(Choice { rule: row.rule, row, grid })
}

/// The control choice: floors no cosine can pass (a cosine is at most 1), so the growing runs have no shape
/// candidates and are the round-3 rule on the same hold-outs.
pub fn control_choice() -> Choice {
    let rule = ShapeRule { score: 2.0, lead: 0.0, limit: 0 };
    Choice { rule, row: GridRow { rule, decisions: 0, right: 0, wrong: 0, objective: 0 }, grid: Vec::new() }
}

fn grid_row(decisions: &[Decision], rule: ShapeRule) -> GridRow {
    let (mut decided, mut right, mut wrong) = (0, 0, 0);
    for d in decisions.iter().filter(|d| passes(d, rule) && (d.with_item || d.with_call)) {
        match d.outcome {
            Outcome::Right => {
                decided += 1;
                right += 1;
            }
            Outcome::Wrong => {
                decided += 1;
                wrong += 1;
            }
            Outcome::Unmeasured => {}
        }
    }
    GridRow { rule, decisions: decided, right, wrong, objective: right as i64 - WRONG_COST * wrong as i64 }
}

/// The witness a decision carries, as the tables group them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Alone,
    WithItem,
    WithCall,
}

impl Group {
    pub const ALL: [Group; 3] = [Group::Alone, Group::WithItem, Group::WithCall];

    pub fn name(self) -> &'static str {
        match self {
            Group::Alone => "shape alone",
            Group::WithItem => "shape and item",
            Group::WithCall => "shape and call",
        }
    }

    fn holds(self, d: &Decision) -> bool {
        match self {
            Group::Alone => !d.with_item && !d.with_call,
            Group::WithItem => d.with_item,
            Group::WithCall => d.with_call,
        }
    }
}

/// The bins of one dimension of the tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dimension {
    Score,
    Lead,
    Offsets,
    StretchLength,
}

impl Dimension {
    pub const ALL: [Dimension; 4] = [Dimension::Score, Dimension::Lead, Dimension::Offsets, Dimension::StretchLength];

    pub fn name(self) -> &'static str {
        match self {
            Dimension::Score => "score",
            Dimension::Lead => "lead",
            Dimension::Offsets => "offsets",
            Dimension::StretchLength => "stretch length",
        }
    }

    fn bin(self, d: &Decision) -> &'static str {
        match self {
            Dimension::Score => ["0.0-0.1", "0.1-0.2", "0.2-0.3", "0.3-0.4", "0.4-0.5", "0.5-0.6", "0.6-0.7", "0.7-0.8", "0.8-0.9", "0.9-1.0"]
                [((d.score * 10.0) as usize).min(9)],
            Dimension::Lead => match d.lead {
                v if v < 0.02 => "0.00-0.02",
                v if v < 0.05 => "0.02-0.05",
                v if v < 0.1 => "0.05-0.10",
                v if v < 0.15 => "0.10-0.15",
                v if v < 0.2 => "0.15-0.20",
                v if v < 0.3 => "0.20-0.30",
                _ => "0.30-1.00",
            },
            Dimension::Offsets => match d.offsets {
                0 => "0",
                1..=2 => "1-2",
                3..=5 => "3-5",
                6..=10 => "6-10",
                11..=20 => "11-20",
                21..=50 => "21-50",
                _ => "51+",
            },
            Dimension::StretchLength => match d.stretch_len {
                0..=10 => "1-10",
                11..=20 => "11-20",
                21..=40 => "21-40",
                41..=60 => "41-60",
                61..=100 => "61-100",
                101..=200 => "101-200",
                _ => "201-400",
            },
        }
    }
}

/// One table bin's counts: right, wrong, and unmeasured decisions (the table adds the 95% upper bound on the
/// error rate `wrong / (right + wrong)`).
fn bin_row(decisions: &[&Decision]) -> (usize, usize, usize) {
    let right = decisions.iter().filter(|d| d.outcome == Outcome::Right).count();
    let wrong = decisions.iter().filter(|d| d.outcome == Outcome::Wrong).count();
    (right, wrong, decisions.len() - right - wrong)
}

/// The table of one half: for every group and dimension, the decisions by bin.
pub fn table_text(decisions: &[Decision]) -> String {
    let mut t = String::from("group\tdimension\tbin\tright\twrong\tunmeasured\tbound95\n");
    for group in Group::ALL {
        for dimension in Dimension::ALL {
            let held: Vec<&Decision> = decisions.iter().filter(|d| group.holds(d)).collect();
            let mut bins: Vec<&'static str> = held.iter().map(|d| dimension.bin(d)).collect();
            bins.sort_unstable();
            bins.dedup();
            for bin in bins {
                let in_bin: Vec<&Decision> = held.iter().copied().filter(|d| dimension.bin(d) == bin).collect();
                let (right, wrong, unmeasured) = bin_row(&in_bin);
                let decided = right + wrong;
                let bound = super::measure::error_upper_95(wrong, decided);
                let _ = writeln!(t, "{}\t{}\t{bin}\t{right}\t{wrong}\t{unmeasured}\t{bound:.4}", group.name(), dimension.name());
            }
        }
    }
    t
}

/// The grid as a table.
pub fn grid_text(choice: &Choice) -> String {
    let mut t = String::from("score\tlead\tlimit\tdecisions\tright\twrong\tobjective\n");
    for r in &choice.grid {
        let _ = writeln!(t, "{}\t{}\t{}\t{}\t{}\t{}\t{}", r.rule.score, r.rule.lead, r.rule.limit, r.decisions, r.right, r.wrong, r.objective);
    }
    t
}

/// The decisions with a second witness under the chosen floors, on one half: right, wrong, unmeasured.
pub fn accepted_text(decisions: &[Decision], rule: ShapeRule) -> String {
    let mut t = String::from("group\tright\twrong\tunmeasured\n");
    for group in Group::ALL {
        let held: Vec<&Decision> = decisions.iter().filter(|d| group.holds(d) && passes(d, rule)).collect();
        let (right, wrong, unmeasured) = bin_row(&held);
        let _ = writeln!(t, "{}\t{right}\t{wrong}\t{unmeasured}", group.name());
    }
    t
}

/// Known and unmatched functions of each build, by whether they are known: how many, their mean number of
/// offsets, of direct callees and of distinct features, and how many the decompiler failed on. `-` where a
/// group is empty.
pub fn population_text(pc: &Build, x: &Build, known_pairs: &[(u32, u32)]) -> String {
    let known_pc: HashSet<u32> = known_pairs.iter().map(|p| p.0).collect();
    let known_x: HashSet<u32> = known_pairs.iter().map(|p| p.1).collect();
    let mut t = String::from("build\tgroup\tfunctions\tmean_offsets\tmean_callees\tmean_features\tunread\n");
    for (build, name, known) in [(pc, "pc", &known_pc), (x, "x", &known_x)] {
        for (group, is_known) in [("known", true), ("unmatched", false)] {
            let held: Vec<&Function> = build.functions.iter().filter(|f| known.contains(&f.va) == is_known).collect();
            let mean = |value: fn(&Function) -> f64| -> String {
                if held.is_empty() {
                    "-".to_string()
                } else {
                    format!("{:.2}", held.iter().map(|f| value(f)).sum::<f64>() / held.len() as f64)
                }
            };
            let unread = held.iter().filter(|f| f.unread.is_some()).count();
            let _ = writeln!(
                t,
                "{name}\t{group}\t{}\t{}\t{}\t{}\t{unread}",
                held.len(),
                mean(|f| f.shape.offsets as f64),
                mean(|f| f.callees.len() as f64),
                mean(|f| f.counts.typed.len() as f64),
            );
        }
    }
    t
}

/// Every wrong decision of one half, one row each: the pair, its hold-out, its witnesses and its numbers, so the
/// wrong pairs can be read against their bodies.
pub fn wrong_text(decisions: &[Decision]) -> String {
    let mut t = String::from("holdout\tpc\tx\tscore\tlead\tstretch_len\toffsets\twith_item\twith_call\n");
    for d in decisions.iter().filter(|d| d.outcome == Outcome::Wrong) {
        let _ = writeln!(
            t,
            "{}\t0x{:08x}\t0x{:08x}\t{:.3}\t{:.3}\t{}\t{}\t{}\t{}",
            d.holdout, d.pc, d.x, d.score, d.lead, d.stretch_len, d.offsets, d.with_item, d.with_call
        );
    }
    t
}

/// Write the grid and the tables of both halves into `out_dir`.
pub fn write(out_dir: &Path, choice: &Choice, half_a: &[Decision], half_b: &[Decision]) -> Result<(), Error> {
    let files = [
        ("shape_grid_A.tsv", grid_text(choice)),
        ("shape_tables_A.tsv", table_text(half_a)),
        ("shape_tables_B.tsv", table_text(half_b)),
        ("shape_floor_B.tsv", accepted_text(half_b, choice.rule)),
        ("shape_floor_A.tsv", accepted_text(half_a, choice.rule)),
        ("shape_wrong_A.tsv", wrong_text(half_a)),
        ("shape_wrong_B.tsv", wrong_text(half_b)),
    ];
    for (name, text) in files {
        let path = out_dir.join(name);
        std::fs::write(&path, text).map_err(|e| Error::new(format!("write {}: {e}", path.display())))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decision(score: f32, outcome: Outcome) -> Decision {
        Decision { holdout: 0, pc: 1, x: 10, score, lead: 0.5, stretch_len: 4, offsets: 2, with_item: true, with_call: false, outcome }
    }

    #[test]
    fn a_wrong_decision_costs_nineteen_right_ones() {
        let choice = choose(&[decision(0.9, Outcome::Right), decision(0.9, Outcome::Wrong)]).unwrap();
        assert_eq!(choice.row.objective, 1 - WRONG_COST);
    }

    #[test]
    fn the_floors_refuse_when_no_decision_has_a_second_witness() {
        let mut alone = decision(0.9, Outcome::Right);
        alone.with_item = false;
        assert!(choose(&[alone]).is_err());
    }

    #[test]
    fn shape_alone_holds_only_without_a_second_witness() {
        let mut d = decision(0.9, Outcome::Right);
        d.with_item = false;
        assert!(Group::Alone.holds(&d));
        d.with_call = true;
        assert!(!Group::Alone.holds(&d));
        assert!(Group::WithCall.holds(&d));
    }
}
