//! Measuring the rule on known pairs hidden from it. A fifth of the usable known pairs is hidden per
//! hold-out, the growing runs on the rest, and every accepted pair that touches a hidden function is
//! checked against the hidden truth: **right** when it is the hidden pair, **wrong** when it touches a
//! hidden function with another partner, **unmeasured** otherwise. Also the full run (no hold-out),
//! the order crossings of its accepted pairs, and the table over the hub caps.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use super::candidates::{Candidate, ShapeRule};
use super::grow::{grow, Grown};
use super::judge::{Build, Known, Kind, Support, Verdict};
use super::offsets::Source;
use super::order::gaps;
use super::sources::{self, Row};
use super::witness::{self, Choice};
use crate::lineages::PairKey;
use crate::matcher::Evidence;
use crate::xmap::Pairs;
use crate::Error;

/// The seed of the hold-outs (hold-out `h` uses `SEED` plus a multiple of the golden ratio constant).
pub const SEED: u64 = 20261228;
/// The hub cap the tables use (the rule); the table over every cap is also written. Round 4 uses 2: at cap 8 a
/// telling call let one helper mislead in all three Xbox builds (the cap 8 table stays beside it).
pub const DEFAULT_CAP: usize = 2;
/// The caps of the table: the number of functions a shared function may be linked to by calls.
pub const CAPS: [(usize, &str); 4] = [(2, "2"), (8, "8"), (32, "32"), (usize::MAX, "none")];

/// The kinds of support a pair was accepted on: which two kinds made it pass. A shape witness is the
/// position witness of its pair, so the splits with a shape are named apart from the order ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Split {
    TwoItems,
    ItemOrder,
    ItemCall,
    OrderCall,
    TwoCalls,
    Other,
    ItemShape,
    ShapeCall,
}

impl Split {
    pub const ALL: [Split; 8] = [
        Split::TwoItems,
        Split::ItemOrder,
        Split::ItemCall,
        Split::OrderCall,
        Split::TwoCalls,
        Split::Other,
        Split::ItemShape,
        Split::ShapeCall,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Split::TwoItems => "two items",
            Split::ItemOrder => "item and order",
            Split::ItemCall => "item and call",
            Split::OrderCall => "order and call",
            Split::TwoCalls => "two calls",
            Split::Other => "other",
            Split::ItemShape => "item and shape",
            Split::ShapeCall => "shape and call",
        }
    }
}

/// The split of a verdict's counting supports: items are strings and constants.
pub fn split_of(v: &Verdict) -> Split {
    let items = v.counting.iter().filter(|s| matches!(s.kind, Kind::String | Kind::Constant)).count();
    let calls = v.counting.iter().filter(|s| s.kind == Kind::Call).count();
    if v.has_kind(Kind::Shape) {
        return if items >= 1 {
            Split::ItemShape
        } else if calls >= 1 {
            Split::ShapeCall
        } else {
            Split::Other
        };
    }
    let order = v.has_kind(Kind::Order);
    if items >= 1 && order {
        Split::ItemOrder
    } else if items >= 2 {
        Split::TwoItems
    } else if items >= 1 && calls >= 1 {
        Split::ItemCall
    } else if order && calls >= 1 {
        Split::OrderCall
    } else if calls >= 2 {
        Split::TwoCalls
    } else {
        Split::Other
    }
}

/// The usable known pairs (both functions exist), and how many refused pairs were left out.
pub fn usable_known(pc: &Build, x: &Build, pairs: &Pairs, refused: &BTreeSet<PairKey>) -> Result<(Vec<(u32, u32)>, usize), Error> {
    let mut usable = Vec::new();
    let mut left_out = 0;
    let mut bad = Vec::new();
    for &(a, b) in &pairs.pairs {
        let key: PairKey = (pairs.image_a.clone(), a, pairs.image_b.clone(), b);
        let both = pc.has(a) && x.has(b);
        match (both, refused.contains(&key)) {
            (true, false) => usable.push((a, b)),
            (true, true) => return Err(Error::new(format!("refused pair 0x{a:08x} -> 0x{b:08x} has both functions"))),
            (false, true) => left_out += 1,
            (false, false) => bad.push(format!("0x{a:08x} -> 0x{b:08x}")),
        }
    }
    if !bad.is_empty() {
        return Err(Error::new(format!(
            "{} known pairs name no function of a build and are not in the refused list:\n  {}",
            bad.len(),
            bad.join("\n  ")
        )));
    }
    Ok((usable, left_out))
}

/// The usable known pairs whose own evidence includes `string` (the matcher accepted them for strings).
pub fn string_evidence(pairs: &Pairs, usable: &HashSet<(u32, u32)>) -> HashSet<(u32, u32)> {
    pairs
        .pairs
        .iter()
        .zip(&pairs.evidence)
        .filter(|((a, b), ev)| usable.contains(&(*a, *b)) && ev.contains(&Evidence::String))
        .map(|(&p, _)| p)
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Right,
    Wrong,
    Unmeasured,
}

impl Outcome {
    pub fn name(self) -> &'static str {
        match self {
            Outcome::Right => "right",
            Outcome::Wrong => "wrong",
            Outcome::Unmeasured => "unmeasured",
        }
    }
}

/// The hidden pairs of hold-out `h`: a seeded shuffle of `pool` (the pairs the hold-out may hide), the first
/// fifth hidden. Hidden pairs are removed from the known set entirely, so no hidden pair takes part in any
/// witness (neither as a neighbour in an order stretch nor as a call link).
pub(super) fn hidden_of(pool: &[(u32, u32)], h: usize) -> Vec<(u32, u32)> {
    let mut rng = Rng::new(SEED.wrapping_add(h as u64 * 0x9E37_79B9_7F4A_7C15));
    let mut shuffled = pool.to_vec();
    rng.shuffle(&mut shuffled);
    shuffled.truncate(pool.len() / 5);
    shuffled
}

/// The outcome of a pair against the hidden truth: right when it is the hidden pair, wrong when it touches a
/// hidden function with another partner, unmeasured otherwise.
pub(super) fn outcome(pc: u32, x: u32, truth: &HashMap<u32, u32>, truth_back: &HashMap<u32, u32>) -> Outcome {
    if truth.get(&pc) == Some(&x) {
        Outcome::Right
    } else if truth.contains_key(&pc) || truth_back.contains_key(&x) {
        Outcome::Wrong
    } else {
        Outcome::Unmeasured
    }
}

/// One round of the hold-outs, over every hold-out: how many pairs it accepted and their outcomes.
#[derive(Clone, Debug, Default)]
pub struct RoundRow {
    pub round: usize,
    pub accepted: usize,
    pub right: usize,
    pub wrong: usize,
    pub unmeasured: usize,
    /// Accepted pairs whose counting support goes through an accepted pair that is wrong.
    pub from_wrong: usize,
    pub conflicts: usize,
}

/// A hidden pair over every hold-out it was hidden in: decided right, wrong (wrong wins), or neither.
#[derive(Clone, Debug)]
pub struct Agg {
    pub right: bool,
    pub wrong: bool,
    /// The first round that decided it.
    pub round: usize,
    /// The split of the decisive decision: the first wrong one, else the first right one.
    pub split: Split,
    /// Whether the matcher accepted this known pair for strings.
    pub string_evidence: bool,
}

/// An accepted pair that is wrong, with its supports and the cause the table assigns it.
#[derive(Clone, Debug)]
pub struct WrongRow {
    pub holdout: usize,
    pub round: usize,
    pub pc: u32,
    pub x: u32,
    pub truth_pc: Option<u32>,
    pub truth_x: Option<u32>,
    pub split: Split,
    pub supports: String,
    pub origins: String,
    pub cause: &'static str,
}

/// Right, wrong and silent over the hidden pairs of the order gaps alone (no witness, no items).
#[derive(Clone, Copy, Debug, Default)]
pub struct Score {
    pub right: usize,
    pub wrong: usize,
    pub silent: usize,
}

fn score_hidden(hidden: &[(u32, u32)], proposals: &[(u32, u32)]) -> Score {
    let by_pc: HashMap<u32, u32> = proposals.iter().copied().collect();
    let by_x: HashMap<u32, u32> = proposals.iter().map(|&(a, b)| (b, a)).collect();
    let mut s = Score::default();
    for &(a, b) in hidden {
        if by_pc.get(&a) == Some(&b) {
            s.right += 1;
        } else if by_pc.contains_key(&a) || by_x.contains_key(&b) {
            s.wrong += 1;
        } else {
            s.silent += 1;
        }
    }
    s
}

/// Every hold-out of one hub cap, with its distinct decided pairs and its wrong pairs.
pub struct HoldoutRun {
    pub holdouts: usize,
    pub hidden_per_holdout: usize,
    pub baseline: Score,
    pub rounds: Vec<RoundRow>,
    pub distinct: BTreeMap<(u32, u32), Agg>,
    pub wrong: Vec<WrongRow>,
    pub decisions: usize,
}

/// One half of the known pairs. Floors are chosen on `A` and reported on `B`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Half {
    A,
    B,
}

impl Half {
    pub fn name(self) -> &'static str {
        match self {
            Half::A => "A",
            Half::B => "B",
        }
    }
}

/// The halves of the known pairs: a seeded shuffle of them in ascending order, the first half of the shuffle
/// is `A`. The result maps each pair to its half, whatever order `known` is in.
pub fn halves(known: &[(u32, u32)]) -> HashMap<(u32, u32), Half> {
    let mut shuffled = known.to_vec();
    shuffled.sort_unstable();
    Rng::new(SEED).shuffle(&mut shuffled);
    let split = shuffled.len() / 2;
    shuffled.into_iter().enumerate().map(|(i, p)| (p, if i < split { Half::A } else { Half::B })).collect()
}

pub(super) struct Rng(u64);

impl Rng {
    pub(super) fn new(seed: u64) -> Rng {
        Rng(seed | 1)
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = (self.next() % (i as u64 + 1)) as usize;
            v.swap(i, j);
        }
    }
}

/// The supports of a pair with where each came from: a known pair, an accepted pair of this hold-out
/// (with its round and outcome), or none.
fn origin_text(counting: &[Support], known0: &HashSet<(u32, u32)>, status: &HashMap<(u32, u32), (usize, Outcome)>) -> (String, bool) {
    let mut from_wrong = false;
    let parts: Vec<String> = counting
        .iter()
        .map(|s| match s.origin {
            None => format!("{}:{}", s.kind.name(), s.detail),
            Some((p, q)) => {
                let pair = format!("0x{p:08x}->0x{q:08x}");
                if known0.contains(&(p, q)) {
                    format!("call {} [{pair} known]", s.detail)
                } else if let Some(&(round, o)) = status.get(&(p, q)) {
                    from_wrong |= o == Outcome::Wrong;
                    format!("call {} [{pair} accepted r{round} {}]", s.detail, o.name())
                } else {
                    format!("call {} [{pair} ?]", s.detail)
                }
            }
        })
        .collect();
    (parts.join(" ; "), from_wrong)
}

fn cause(from_wrong: bool, counting: &[Support]) -> &'static str {
    if from_wrong {
        "chained from an accepted pair that is wrong"
    } else if counting.iter().all(|s| matches!(s.kind, Kind::String | Kind::Constant)) {
        "shared items only: the truth pairs the functions differently"
    } else {
        "call or order support through a pair not measured"
    }
}

/// Run `holdouts` hold-outs of one fifth of `known_pairs`, each grown with hub cap `cap`.
/// Run `holdouts` hold-outs; each hides a fifth of `pool` (a subset of `known_pairs`) and grows from the rest.
pub fn holdout_run(
    pc: &Build,
    x: &Build,
    known_pairs: &[(u32, u32)],
    pool: &[(u32, u32)],
    string_ev: &HashSet<(u32, u32)>,
    cap: usize,
    rule: ShapeRule,
    holdouts: usize,
) -> HoldoutRun {
    let hidden_per_holdout = pool.len() / 5;
    let mut run = HoldoutRun {
        holdouts,
        hidden_per_holdout,
        baseline: Score::default(),
        rounds: Vec::new(),
        distinct: BTreeMap::new(),
        wrong: Vec::new(),
        decisions: 0,
    };
    let mut rounds: BTreeMap<usize, RoundRow> = BTreeMap::new();
    for h in 0..holdouts {
        let hidden: Vec<(u32, u32)> = hidden_of(pool, h);
        let hidden_set: HashSet<(u32, u32)> = hidden.iter().copied().collect();
        let known0: Vec<(u32, u32)> = known_pairs.iter().copied().filter(|p| !hidden_set.contains(p)).collect();
        let known0_set: HashSet<(u32, u32)> = known0.iter().copied().collect();
        let truth: HashMap<u32, u32> = hidden.iter().copied().collect();
        let truth_back: HashMap<u32, u32> = hidden.iter().map(|&(a, b)| (b, a)).collect();

        let known0_pc: HashSet<u32> = known0.iter().map(|k| k.0).collect();
        let known0_x: HashSet<u32> = known0.iter().map(|k| k.1).collect();
        let pc_free: Vec<u32> = pc.functions.iter().map(|f| f.va).filter(|va| !known0_pc.contains(va)).collect();
        let x_free: Vec<u32> = x.functions.iter().map(|f| f.va).filter(|vb| !known0_x.contains(vb)).collect();
        let order_only: Vec<(u32, u32)> = gaps(&Known::new(known0.clone()), &pc_free, &x_free).proposals.iter().map(|&(a, b, _)| (a, b)).collect();
        let s = score_hidden(&hidden, &order_only);
        run.baseline.right += s.right;
        run.baseline.wrong += s.wrong;
        run.baseline.silent += s.silent;

        let grown: Grown = grow(pc, x, &known0, cap, rule);
        for c in &grown.conflicts {
            rounds.entry(c.round).or_insert_with(|| RoundRow { round: c.round, ..Default::default() }).conflicts += 1;
        }
        let status: HashMap<(u32, u32), (usize, Outcome)> = grown
            .accepted
            .iter()
            .map(|c| ((c.pc, c.x), (c.round, outcome(c.pc, c.x, &truth, &truth_back))))
            .collect();
        for c in &grown.accepted {
            run.decisions += 1;
            let o = outcome(c.pc, c.x, &truth, &truth_back);
            let split = split_of(&c.verdict);
            let (origins, from_wrong) = origin_text(&c.verdict.counting, &known0_set, &status);
            let row = rounds.entry(c.round).or_insert_with(|| RoundRow { round: c.round, ..Default::default() });
            row.accepted += 1;
            row.from_wrong += usize::from(from_wrong);
            match o {
                Outcome::Right => row.right += 1,
                Outcome::Wrong => row.wrong += 1,
                Outcome::Unmeasured => row.unmeasured += 1,
            }
            let mut touched: Vec<((u32, u32), Outcome)> = Vec::new();
            match o {
                Outcome::Right => touched.push(((c.pc, c.x), Outcome::Right)),
                Outcome::Wrong => {
                    if let Some(&t) = truth.get(&c.pc) {
                        touched.push(((c.pc, t), Outcome::Wrong));
                    }
                    if let Some(&t) = truth_back.get(&c.x) {
                        touched.push(((t, c.x), Outcome::Wrong));
                    }
                }
                Outcome::Unmeasured => {}
            }
            for (pair, o2) in touched {
                let e = run.distinct.entry(pair).or_insert(Agg {
                    right: false,
                    wrong: false,
                    round: c.round,
                    split,
                    string_evidence: string_ev.contains(&pair),
                });
                e.round = e.round.min(c.round);
                match o2 {
                    Outcome::Right => {
                        if !e.right && !e.wrong {
                            e.split = split;
                        }
                        e.right = true;
                    }
                    Outcome::Wrong => {
                        if !e.wrong {
                            e.split = split;
                        }
                        e.wrong = true;
                    }
                    Outcome::Unmeasured => {}
                }
            }
            if o == Outcome::Wrong {
                run.wrong.push(WrongRow {
                    holdout: h,
                    round: c.round,
                    pc: c.pc,
                    x: c.x,
                    truth_pc: truth.get(&c.pc).copied(),
                    truth_x: truth_back.get(&c.x).copied(),
                    split,
                    supports: c.verdict.counting.iter().map(|s| format!("{}:{}", s.kind.name(), s.detail)).collect::<Vec<_>>().join(" ; "),
                    origins,
                    cause: cause(from_wrong, &c.verdict.counting),
                });
            }
        }
    }
    run.rounds = rounds.into_values().collect();
    run
}

/// The totals of one hold-out run.
#[derive(Clone, Debug)]
pub struct Summary {
    pub decisions: usize,
    pub decided: usize,
    pub right: usize,
    pub wrong: usize,
    pub bound: f64,
    /// Per split: decided pairs (right, wrong), and the same for pairs the matcher did not accept for strings.
    pub by_split: Vec<(Split, (usize, usize), (usize, usize))>,
}

pub fn summarize(run: &HoldoutRun) -> Summary {
    let decided = run.distinct.values().filter(|a| a.right || a.wrong).count();
    let wrong = run.distinct.values().filter(|a| a.wrong).count();
    let right = run.distinct.values().filter(|a| a.right && !a.wrong).count();
    let by_split = Split::ALL
        .iter()
        .map(|&sp| {
            let mut all = (0, 0);
            let mut no_string = (0, 0);
            for a in run.distinct.values().filter(|a| a.split == sp && (a.right || a.wrong)) {
                let add = |t: &mut (usize, usize)| {
                    if a.wrong {
                        t.1 += 1;
                    } else {
                        t.0 += 1;
                    }
                };
                add(&mut all);
                if !a.string_evidence {
                    add(&mut no_string);
                }
            }
            (sp, all, no_string)
        })
        .collect();
    Summary { decisions: run.decisions, decided, right, wrong, bound: error_upper_95(wrong, decided), by_split }
}

/// The one-sided 95% upper bound on an error rate after `wrong` errors in `n` decisions (exact binomial,
/// Clopper-Pearson). For no error it is about 3/n.
pub fn error_upper_95(wrong: usize, n: usize) -> f64 {
    if n == 0 {
        return 1.0;
    }
    let mut ln_fact = vec![0.0f64; n + 1];
    for i in 1..=n {
        ln_fact[i] = ln_fact[i - 1] + (i as f64).ln();
    }
    let ln_choose = |k: usize| ln_fact[n] - ln_fact[k] - ln_fact[n - k];
    let cdf = |p: f64| -> f64 {
        (0..=wrong.min(n))
            .map(|k| (ln_choose(k) + k as f64 * p.ln() + (n - k) as f64 * (1.0 - p).ln()).exp())
            .sum()
    };
    let (mut lo, mut hi) = (0.0f64, 1.0f64);
    for _ in 0..200 {
        let mid = (lo + hi) / 2.0;
        if cdf(mid) > 0.05 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    hi
}

/// Accepted pairs that break the order the known matches assert. Between two consecutive known matches
/// `(a1, b1)`, `(a2, b2)` that agree in order (`b1 < b2`), a pair whose first function lies between `a1`
/// and `a2` must have its second function between `b1` and `b2`. Returns `(pc, x, lower, upper)` per break.
/// A pair outside the range of the known matches is bracketed by nothing and is not a break.
pub fn order_violations(accepted: &[Candidate], known: &[(u32, u32)]) -> Vec<(u32, u32, (u32, u32), (u32, u32))> {
    let mut sorted = known.to_vec();
    sorted.sort_unstable();
    let mut out = Vec::new();
    for c in accepted {
        let i = sorted.partition_point(|&(a, _)| a < c.pc);
        if i == 0 || i >= sorted.len() {
            continue;
        }
        let (lo, hi) = (sorted[i - 1], sorted[i]);
        if lo.1 < hi.1 && !(lo.1 < c.x && c.x < hi.1) {
            out.push((c.pc, c.x, lo, hi));
        }
    }
    out
}

fn fmt_supports(v: &Verdict) -> String {
    v.counting
        .iter()
        .map(|s| match s.origin {
            Some((p, q)) => format!("{}:{} [0x{p:08x}->0x{q:08x}]", s.kind.name(), s.detail),
            None => format!("{}:{}", s.kind.name(), s.detail),
        })
        .collect::<Vec<_>>()
        .join(" ; ")
}

fn fmt_ambiguous(v: &Verdict) -> String {
    v.ambiguous.iter().map(|(s, r)| format!("{}:{} [{r}]", s.kind.name(), s.detail)).collect::<Vec<_>>().join(" ; ")
}

/// How a pair that shares unique items relates to the known matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Relation {
    /// Both functions are the known pair.
    Agree,
    /// One function is known, with another partner.
    Contradict,
    /// Both functions are unmatched; `one_to_one` when no other shared-item pair holds either of them.
    New { one_to_one: bool },
}

/// The pairs sharing unique items, by kind of item, and how each relates to the known matches.
#[derive(Clone, Copy, Debug, Default)]
pub struct ItemCounts {
    pub pairs: usize,
    pub agree: usize,
    pub contradict: usize,
    pub new: usize,
    pub new_one_to_one: usize,
}

impl ItemCounts {
    fn add(&mut self, r: Relation) {
        self.pairs += 1;
        match r {
            Relation::Agree => self.agree += 1,
            Relation::Contradict => self.contradict += 1,
            Relation::New { one_to_one } => {
                self.new += 1;
                self.new_one_to_one += usize::from(one_to_one);
            }
        }
    }
}

/// The item statistics of one build pair: pairs with at least one shared unique string, with at least one
/// shared unique constant, and with two or more shared unique items of either kind.
#[derive(Clone, Copy, Debug, Default)]
pub struct ItemStats {
    pub strings: ItemCounts,
    pub constants: ItemCounts,
    pub two_or_more: ItemCounts,
}

/// Count the pairs that share unique items (a string or constant that exactly one function of each build
/// holds), with their relation to `known`.
pub fn item_stats(pc: &Build, x: &Build, known: &Known) -> ItemStats {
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
    // Per pair: (shared strings, shared constants).
    let mut shared: BTreeMap<(u32, u32), (usize, usize)> = BTreeMap::new();
    for f in &pc.functions {
        for s in f.strings.iter().filter(|s| pc.unique_string(s)) {
            if let Some(&b) = x_string.get(s.as_str()) {
                shared.entry((f.va, b)).or_default().0 += 1;
            }
        }
        for k in f.constants.iter().filter(|k| pc.unique_constant(**k)) {
            if let Some(&b) = x_constant.get(k) {
                shared.entry((f.va, b)).or_default().1 += 1;
            }
        }
    }
    let mut per_pc: HashMap<u32, usize> = HashMap::new();
    let mut per_x: HashMap<u32, usize> = HashMap::new();
    for &(a, b) in shared.keys() {
        *per_pc.entry(a).or_insert(0) += 1;
        *per_x.entry(b).or_insert(0) += 1;
    }
    let mut stats = ItemStats::default();
    for (&(a, b), &(s, k)) in &shared {
        let relation = if known.x_of(a) == Some(b) {
            Relation::Agree
        } else if known.x_of(a).is_some() || known.pc_of(b).is_some() {
            Relation::Contradict
        } else {
            Relation::New { one_to_one: per_pc[&a] == 1 && per_x[&b] == 1 }
        };
        if s > 0 {
            stats.strings.add(relation);
        }
        if k > 0 {
            stats.constants.add(relation);
        }
        if s + k >= 2 {
            stats.two_or_more.add(relation);
        }
    }
    stats
}

/// Everything one pair of builds measured, as printed.
pub struct Report {
    pub items: ItemStats,
    pub known: usize,
    pub refused_left_out: usize,
    pub string_known: usize,
    pub holdouts: usize,
    pub hidden_per_holdout: usize,
    pub baseline: Score,
    /// `(cap label, summary)` for every cap in [`CAPS`].
    pub caps: Vec<(&'static str, Summary)>,
    pub main_rounds: Vec<RoundRow>,
    pub main: Summary,
    pub full: Grown,
    /// Accepted pairs of the full run that break the known order (see [`order_violations`]).
    pub full_violations: usize,
    /// Accepted pairs of the full run that share a function with a known pair (must be none).
    pub full_shared_known: usize,
    /// Accepted pairs of the full run that carry a refusal (must be none).
    pub full_refuted: usize,
    /// The two sources compared on the known pairs, per half ([`sources::compare`]).
    pub sources: Vec<(Source, Half, Row)>,
    /// The shape floors chosen on half `A`, with their grid ([`witness::choose`]).
    pub choice: Choice,
}

/// The tables of one run, borrowed for writing.
struct Tables<'a> {
    pc: &'a Build,
    x: &'a Build,
    run: &'a HoldoutRun,
    main: &'a Summary,
    full: &'a Grown,
    violations: &'a [(u32, u32, (u32, u32), (u32, u32))],
    caps: &'a [(&'static str, Summary)],
}

/// Run every measurement of one pair of builds and write its tables into `out_dir`.
///
/// The shape floors are chosen on the hold-outs that hide half `A` of the known pairs ([`witness`]); every
/// growing run, the full run and the tables after that use the chosen floors and report on the hold-outs
/// that hide half `B`. The hub caps run on their own threads.
pub fn run(
    pc: &Build,
    x: &Build,
    pairs: &Pairs,
    refused: &BTreeSet<PairKey>,
    out_dir: &Path,
    holdouts: usize,
    no_shape: bool,
) -> Result<Report, Error> {
    let (known_pairs, refused_left_out) = usable_known(pc, x, pairs, refused)?;
    let usable: HashSet<(u32, u32)> = known_pairs.iter().copied().collect();
    let string_ev = string_evidence(pairs, &usable);
    let source_rows = sources::compare(pc, x, &known_pairs);
    write_file(&out_dir.join("sources.tsv"), &sources::text(&source_rows))?;

    let split = halves(&known_pairs);
    let pool_of = |half: Half| -> Vec<(u32, u32)> { known_pairs.iter().copied().filter(|p| split[p] == half).collect() };
    let (pool_a, pool_b) = (pool_of(Half::A), pool_of(Half::B));
    let decisions_a = witness::round_one(pc, x, &known_pairs, &pool_a, holdouts, DEFAULT_CAP)?;
    let choice = if no_shape { witness::control_choice() } else { witness::choose(&decisions_a)? };
    let rule = choice.rule;
    let decisions_b = witness::round_one(pc, x, &known_pairs, &pool_b, holdouts, DEFAULT_CAP)?;
    witness::write(out_dir, &choice, &decisions_a, &decisions_b)?;
    write_file(&out_dir.join("population.tsv"), &witness::population_text(pc, x, &known_pairs))?;

    let runs: Vec<(usize, &'static str, HoldoutRun)> = std::thread::scope(|scope| {
        let (known_ref, pool_ref, ev_ref) = (&known_pairs, &pool_b, &string_ev);
        let handles: Vec<_> = CAPS
            .iter()
            .map(|&(cap, label)| (cap, label, scope.spawn(move || holdout_run(pc, x, known_ref, pool_ref, ev_ref, cap, rule, holdouts))))
            .collect();
        handles
            .into_iter()
            .map(|(cap, label, handle)| Ok((cap, label, handle.join().map_err(|_| Error::new("a hub-cap thread panicked"))?)))
            .collect::<Result<Vec<_>, Error>>()
    })?;
    let mut caps = Vec::new();
    let mut main_run: Option<HoldoutRun> = None;
    for (cap, label, r) in runs {
        caps.push((label, summarize(&r)));
        if cap == DEFAULT_CAP {
            main_run = Some(r);
        }
    }
    let Some(main_run) = main_run else {
        return Err(Error::new("DEFAULT_CAP is not one of CAPS"));
    };
    let full = grow(pc, x, &known_pairs, DEFAULT_CAP, rule);
    let violations = order_violations(&full.accepted, &known_pairs);
    let known_pc: HashSet<u32> = known_pairs.iter().map(|k| k.0).collect();
    let known_x: HashSet<u32> = known_pairs.iter().map(|k| k.1).collect();
    let full_shared_known = full.accepted.iter().filter(|c| known_pc.contains(&c.pc) || known_x.contains(&c.x)).count();
    let full_refuted = full.accepted.iter().filter(|c| !c.verdict.refutes.is_empty()).count();
    let main = summarize(&main_run);
    let items = item_stats(pc, x, &Known::new(known_pairs.clone()));
    let tables = Tables { pc, x, run: &main_run, main: &main, full: &full, violations: &violations, caps: &caps };
    write_outputs(out_dir, &tables)?;
    Ok(Report {
        items,
        known: known_pairs.len(),
        refused_left_out,
        string_known: string_ev.len(),
        holdouts,
        hidden_per_holdout: main_run.hidden_per_holdout,
        baseline: main_run.baseline,
        caps,
        main_rounds: main_run.rounds.clone(),
        main,
        full,
        full_violations: violations.len(),
        full_shared_known,
        full_refuted,
        sources: source_rows,
        choice,
    })
}

fn write_outputs(out_dir: &Path, t: &Tables) -> Result<(), Error> {
    let mut accepted = String::from("pc\tx\tround\tsplit\tcounting\tambiguous\tpc_name\tx_name\n");
    for c in &t.full.accepted {
        let _ = writeln!(
            accepted,
            "0x{:08x}\t0x{:08x}\t{}\t{}\t{}\t{}\t{}\t{}",
            c.pc,
            c.x,
            c.round,
            split_of(&c.verdict).name(),
            fmt_supports(&c.verdict),
            fmt_ambiguous(&c.verdict),
            t.pc.get(c.pc).name,
            t.x.get(c.x).name,
        );
    }
    let mut conflicts = String::from("round\tpc\tx\tcounting\tambiguous\n");
    for c in &t.full.conflicts {
        let _ = writeln!(conflicts, "{}\t0x{:08x}\t0x{:08x}\t{}\t{}", c.round, c.pc, c.x, fmt_supports(&c.verdict), fmt_ambiguous(&c.verdict));
    }
    let mut violations_text = String::from("pc\tx\tlower_pc\tlower_x\tupper_pc\tupper_x\n");
    for &(a, b, lo, hi) in t.violations {
        let _ = writeln!(violations_text, "0x{a:08x}\t0x{b:08x}\t0x{:08x}\t0x{:08x}\t0x{:08x}\t0x{:08x}", lo.0, lo.1, hi.0, hi.1);
    }
    let mut rounds = String::from("round\taccepted\tright\twrong\tunmeasured\tfrom_wrong\tconflicts\n");
    for r in &t.run.rounds {
        let _ = writeln!(rounds, "{}\t{}\t{}\t{}\t{}\t{}\t{}", r.round, r.accepted, r.right, r.wrong, r.unmeasured, r.from_wrong, r.conflicts);
    }
    let mut split = String::from("split\tdistinct_right\tdistinct_wrong\tright_not_string_evidence\twrong_not_string_evidence\n");
    for (sp, all, no_string) in &t.main.by_split {
        let _ = writeln!(split, "{}\t{}\t{}\t{}\t{}", sp.name(), all.0, all.1, no_string.0, no_string.1);
    }
    let mut caps_text = String::from("cap\tdecisions\tdecided\tright\twrong\tbound95\n");
    for (label, s) in t.caps {
        let _ = writeln!(caps_text, "{label}\t{}\t{}\t{}\t{}\t{:.4}", s.decisions, s.decided, s.right, s.wrong, s.bound);
    }
    let mut distinct = String::from("pc_truth\tx_truth\tdecided\tsplit\tfirst_round\tstring_evidence\n");
    for (&(a, b), g) in &t.run.distinct {
        if !(g.right || g.wrong) {
            continue;
        }
        let verdict = if g.wrong { "wrong" } else { "right" };
        let _ = writeln!(distinct, "0x{a:08x}\t0x{b:08x}\t{verdict}\t{}\t{}\t{}", g.split.name(), g.round, g.string_evidence);
    }
    let mut wrong = String::from("holdout\tround\tpc\tx\ttruth_pc\ttruth_x\tsplit\tsupports\torigins\tcause\n");
    for w in &t.run.wrong {
        let opt = |v: Option<u32>| v.map_or("-".to_string(), |v| format!("0x{v:08x}"));
        let _ = writeln!(
            wrong,
            "{}\t{}\t0x{:08x}\t0x{:08x}\t{}\t{}\t{}\t{}\t{}\t{}",
            w.holdout,
            w.round,
            w.pc,
            w.x,
            opt(w.truth_pc),
            opt(w.truth_x),
            w.split.name(),
            w.supports,
            w.origins,
            w.cause
        );
    }
    write_file(&out_dir.join("accepted_full.tsv"), &accepted)?;
    write_file(&out_dir.join("conflicts_full.tsv"), &conflicts)?;
    write_file(&out_dir.join("order_violations_full.tsv"), &violations_text)?;
    write_file(&out_dir.join("rounds.tsv"), &rounds)?;
    write_file(&out_dir.join("split.tsv"), &split)?;
    write_file(&out_dir.join("cap_table.tsv"), &caps_text)?;
    write_file(&out_dir.join("distinct_decided.tsv"), &distinct)?;
    write_file(&out_dir.join("wrong_decisions.tsv"), &wrong)?;
    Ok(())
}

fn write_file(path: &Path, text: &str) -> Result<(), Error> {
    std::fs::write(path, text).map_err(|e| Error::new(format!("write {}: {e}", path.display())))
}

/// The printed summary of one pair of builds.
pub fn summary_text(r: &Report) -> String {
    let mut t = String::new();
    let _ = writeln!(
        t,
        "known      {} usable pairs ({} refused left out; {} accepted by the matcher for strings)",
        r.known, r.refused_left_out, r.string_known
    );
    let _ = writeln!(
        t,
        "order alone (round 1 gaps, no items): right {} wrong {} silent {} over {} hidden pairs ({} hold-outs of {})",
        r.baseline.right,
        r.baseline.wrong,
        r.baseline.silent,
        r.holdouts * r.hidden_per_holdout,
        r.holdouts,
        r.hidden_per_holdout
    );
    let item_line = |name: &str, c: &ItemCounts| {
        format!(
            "{name:<22} pairs {:>5}  agree {:>4}  contradict {:>4}  new {:>5} (one-to-one {:>5})",
            c.pairs, c.agree, c.contradict, c.new, c.new_one_to_one
        )
    };
    let _ = writeln!(t, "{}", item_line("one or more strings", &r.items.strings));
    let _ = writeln!(t, "{}", item_line("one or more constants", &r.items.constants));
    let _ = writeln!(t, "{}", item_line("two or more items", &r.items.two_or_more));
    let _ = writeln!(t, "cap        decisions  distinct  right  wrong  bound95");
    for (label, s) in &r.caps {
        let _ = writeln!(t, "{label:<10} {:>9}  {:>8}  {:>5}  {:>5}  {:.4}", s.decisions, s.decided, s.right, s.wrong, s.bound);
    }
    let _ = writeln!(t, "round    accepted  right  wrong  unmeasured  from_wrong  conflicts");
    for row in &r.main_rounds {
        let _ = writeln!(
            t,
            "{:<8} {:>9}  {:>5}  {:>5}  {:>10}  {:>10}  {:>9}",
            row.round, row.accepted, row.right, row.wrong, row.unmeasured, row.from_wrong, row.conflicts
        );
    }
    let _ = writeln!(t, "split      distinct right/wrong      not string-evidenced right/wrong");
    for (sp, all, no_string) in &r.main.by_split {
        let _ = writeln!(t, "{:<16} {:>5} / {:<5}            {:>5} / {:<5}", sp.name(), all.0, all.1, no_string.0, no_string.1);
    }
    let _ = writeln!(
        t,
        "full run   {} accepted in {} rounds; {} conflicts listed; {} break the known order; {} share a function with a known pair; {} carry a refusal",
        r.full.accepted.len(),
        r.full.per_round.len(),
        r.full.conflicts.len(),
        r.full_violations,
        r.full_shared_known,
        r.full_refuted
    );
    let g = &r.choice.row;
    let _ = writeln!(
        t,
        "shape floors in use: score {} lead {} limit {}; half A choice objective {} ({} decided with a second witness: {} right, {} wrong; the control sets none)",
        g.rule.score, g.rule.lead, g.rule.limit, g.objective, g.decisions, g.right, g.wrong
    );
    for (source, half, row) in &r.sources {
        let _ = writeln!(
            t,
            "source {:<6} half {} ({:>4} known)  tested {:>5}  with choice {:>5}  top1 {:>5}  decided {:>4}  wrong {}",
            source.name(),
            half.name(),
            row.known,
            row.tested,
            row.with_choice,
            row.top1,
            row.decided,
            row.wrong
        );
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pair_outside_the_order_of_its_bracketing_known_matches_is_a_violation() {
        let cand = |pc, x| Candidate { pc, x, gap_size: None, shape: None, verdict: Verdict::default(), round: 1 };
        // Known (1,10) and (9,90) agree; 5 must map into (10,90).
        let known = [(1, 10), (9, 90)];
        let found = order_violations(&[cand(5, 95), cand(5, 50)], &known);
        assert_eq!(found, vec![(5, 95, (1, 10), (9, 90))]);
        // Outside the known range nothing brackets the pair.
        assert!(order_violations(&[cand(20, 500)], &known).is_empty());
    }

    #[test]
    fn the_error_bound_is_the_exact_binomial_upper_limit() {
        let zero = error_upper_95(0, 100);
        assert!((zero - (1.0 - 0.05f64.powf(0.01))).abs() < 1e-6, "{zero}");
        assert!((zero - 3.0 / 100.0).abs() < 0.001);
        assert!((error_upper_95(0, 3) - (1.0 - 0.05f64.powf(1.0 / 3.0))).abs() < 1e-6);
        assert!(error_upper_95(5, 100) > error_upper_95(1, 100));
    }

    #[test]
    fn a_split_follows_the_kinds_of_the_counting_supports() {
        let s = |kind: Kind| Support { kind, detail: String::new(), origin: None };
        let v = |kinds: &[Kind]| Verdict { counting: kinds.iter().map(|&k| s(k)).collect(), ..Default::default() };
        assert_eq!(split_of(&v(&[Kind::String, Kind::Constant])), Split::TwoItems);
        assert_eq!(split_of(&v(&[Kind::String, Kind::Order])), Split::ItemOrder);
        assert_eq!(split_of(&v(&[Kind::Constant, Kind::Call])), Split::ItemCall);
        assert_eq!(split_of(&v(&[Kind::Order, Kind::Call])), Split::OrderCall);
        assert_eq!(split_of(&v(&[Kind::Call, Kind::Call])), Split::TwoCalls);
        assert_eq!(split_of(&v(&[Kind::Shape, Kind::String])), Split::ItemShape, "a shape is named apart from an order");
        assert_eq!(split_of(&v(&[Kind::Shape, Kind::Call])), Split::ShapeCall);
    }

    #[test]
    fn the_halves_cover_every_known_pair_once_and_differ_in_size_by_at_most_one() {
        let known: Vec<(u32, u32)> = (0..11).map(|i| (i, i + 100)).collect();
        let h = halves(&known);
        assert_eq!(h.len(), known.len());
        let a = h.values().filter(|&&half| half == Half::A).count();
        assert_eq!(a, 5, "the first half of a shuffle of 11 is 5");
    }

}
