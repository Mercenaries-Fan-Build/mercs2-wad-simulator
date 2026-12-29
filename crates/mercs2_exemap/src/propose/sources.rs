//! Choosing the source of the offsets. Each known pair is tested the way the rough script tested it: inside
//! the stretch between its two neighbours (the other build's functions strictly between the neighbours'
//! partners, at most 60 of them), its true partner must be the best by cosine, and the pair must be the best
//! of the first build's stretch for that partner too (both ways). Reported per source and per half of the
//! known pairs (the halves are fixed by [`super::measure::SEED`]), so the choice can be read on either half.

use std::collections::HashMap;
use std::fmt::Write as _;

use super::judge::Build;
use super::measure::{halves, Half};
use super::offsets::{Counts, Source};
use super::shape::{cosine, weigh, Shape};

/// The most functions of the other build a stretch may hold for this test (the rough script's limit).
const STRETCH_LIMIT: usize = 60;
/// A both-ways decision needs this cosine and this lead over the second best.
const DECIDE_SCORE: f32 = 0.5;
const DECIDE_LEAD: f32 = 0.3;

/// Counts for one source and one half.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Row {
    /// Known pairs of the half (every known pair, tested or not).
    pub known: usize,
    /// Known pairs with a stretch to test in.
    pub tested: usize,
    /// Tested pairs whose stretch holds more than one candidate.
    pub with_choice: usize,
    /// Those whose true partner is the best by cosine.
    pub top1: usize,
    /// Decisions: both ways, score and lead above the floors.
    pub decided: usize,
    /// Decisions that are wrong.
    pub wrong: usize,
}

/// The shapes of every function of both builds under `source`, by index into each build's functions.
fn shapes(pc: &Build, x: &Build, source: Source) -> (Vec<Shape>, Vec<Shape>) {
    let lists: Vec<Vec<&Counts>> = vec![pc.functions.iter().map(|f| &f.counts).collect(), x.functions.iter().map(|f| &f.counts).collect()];
    let mut all = weigh(source, &lists).into_iter();
    (all.next().unwrap_or_default(), all.next().unwrap_or_default())
}

/// One known pair's test under the shapes: whether it is tested, its top choice correct, decided, wrong.
struct Test {
    with_choice: bool,
    top1: bool,
    decided: bool,
}

/// The stretch test of known pair `t` of the sorted known pairs `kp` (by first build's address).
fn test_pair(pc: &Build, x: &Build, sp: &[Shape], sx: &[Shape], known: &[(u32, u32)], t: usize) -> Option<Test> {
    let (lo_pc, lo_x) = known[t - 1];
    let (hi_pc, hi_x) = known[t + 1];
    let (a, truth) = known[t];
    if !(lo_x < hi_x) {
        return None;
    }
    let xs: Vec<usize> = (0..x.functions.len()).filter(|&j| lo_x < x.functions[j].va && x.functions[j].va < hi_x).collect();
    let ps: Vec<usize> = (0..pc.functions.len()).filter(|&i| lo_pc < pc.functions[i].va && pc.functions[i].va < hi_pc).collect();
    if xs.len() > STRETCH_LIMIT || ps.len() > STRETCH_LIMIT || !xs.iter().any(|&j| x.functions[j].va == truth) {
        return None;
    }
    let ai = pc.functions.iter().position(|f| f.va == a)?;
    let mut best = (usize::MAX, f32::MIN);
    let mut second = f32::MIN;
    for &j in &xs {
        let s = cosine(&sp[ai], &sx[j]);
        if s > best.1 {
            second = best.1;
            best = (j, s);
        } else if s > second {
            second = s;
        }
    }
    let lead = best.1 - if second == f32::MIN { 0.0 } else { second };
    let top1 = x.functions[best.0].va == truth;
    let mut back = (usize::MAX, f32::MIN);
    for &i in &ps {
        let s = cosine(&sp[i], &sx[best.0]);
        if s > back.1 {
            back = (i, s);
        }
    }
    let decided = back.0 == ai && best.1 >= DECIDE_SCORE && lead >= DECIDE_LEAD;
    Some(Test { with_choice: xs.len() > 1, top1, decided })
}

/// Compare the two sources on the known pairs, per half: rows of `(source, half, Row)`.
pub fn compare(pc: &Build, x: &Build, known: &[(u32, u32)]) -> Vec<(Source, Half, Row)> {
    let mut sorted = known.to_vec();
    sorted.sort_unstable();
    let half_of: HashMap<(u32, u32), Half> = halves(&sorted);
    let mut out = Vec::new();
    for source in [Source::Typed, Source::Rough] {
        let (sp, sx) = shapes(pc, x, source);
        let mut rows = [(Half::A, Row::default()), (Half::B, Row::default())];
        for &pair in &sorted {
            rows[usize::from(half_of[&pair] == Half::B)].1.known += 1;
        }
        for t in 1..sorted.len().saturating_sub(1) {
            let Some(test) = test_pair(pc, x, &sp, &sx, &sorted, t) else {
                continue;
            };
            let row = &mut rows[usize::from(half_of[&sorted[t]] == Half::B)].1;
            row.tested += 1;
            row.with_choice += usize::from(test.with_choice);
            row.top1 += usize::from(test.top1);
            if test.decided {
                row.decided += 1;
                row.wrong += usize::from(!test.top1);
            }
        }
        out.extend(rows.iter().map(|&(h, r)| (source, h, r)));
    }
    out
}

/// The comparison as a table: one line per source and half.
pub fn text(rows: &[(Source, Half, Row)]) -> String {
    let mut t = String::from("source\thalf\tknown\ttested\twith_choice\ttop1\tdecided\twrong\n");
    for (source, half, r) in rows {
        let _ = writeln!(
            t,
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            source.name(),
            half.name(),
            r.known,
            r.tested,
            r.with_choice,
            r.top1,
            r.decided,
            r.wrong
        );
    }
    t
}
