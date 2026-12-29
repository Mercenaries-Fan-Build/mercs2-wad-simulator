//! The cross-build check. When a function A of the first build is accepted against B in one build and
//! against C in another, B and C should lie in one lineage (`exemap lineages`, the existing pairs). The
//! check needs no hold-out. Per pair of partners: **agree** when both are in the same lineage, **disagree**
//! when both are in lineages of more than one function and the lineages differ, **unjudged** when either
//! is a lineage of one (nothing says it is matched to anything), or when one is PS3 and the other Xbox
//! (lineage reaches them only through the PC; [`crosscheck`] judges those pairs directly).
//!
//! [`strict`] lists the PC functions whose three Xbox builds each give one partner, none of them disagreeing.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::Path;

use crate::Error;

/// One accepted pair of a run, read from its `accepted_full.tsv`.
#[derive(Clone, Debug)]
pub struct Accepted {
    pub pc: u32,
    pub x: u32,
    pub x_build: String,
    pub round: usize,
    pub split: String,
    pub supports: String,
}

/// The lineage of every function of the lineages file: its name and whether it is a lineage of one.
pub struct Lineages(HashMap<(String, u32), (String, bool)>);

/// Read the accepted pairs of a run folder (`<pc>__<x>/accepted_full.tsv`); `x_build` is the second build.
pub fn read_accepted(run_dir: &Path, x_build: &str) -> Result<Vec<Accepted>, Error> {
    let path = run_dir.join("accepted_full.tsv");
    let text = std::fs::read_to_string(&path).map_err(|e| Error::new(format!("read {}: {e}", path.display())))?;
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate().skip(1) {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 6 {
            return Err(Error::new(format!("{} line {}: {} fields", path.display(), i + 1, f.len())));
        }
        out.push(Accepted {
            pc: crate::xmap::parse_address(f[0])?,
            x: crate::xmap::parse_address(f[1])?,
            x_build: x_build.to_string(),
            round: f[2].parse().map_err(|e| Error::new(format!("{} line {}: round: {e}", path.display(), i + 1)))?,
            split: f[3].to_string(),
            supports: f[4].to_string(),
        });
    }
    Ok(out)
}

/// Read `lineages.tsv`: `lineage`, `image_id`, `function`, `joined_by`. A function whose `joined_by` is
/// `-` is a lineage of one.
pub fn read_lineages(path: &Path) -> Result<Lineages, Error> {
    let text = std::fs::read_to_string(path).map_err(|e| Error::new(format!("read {}: {e}", path.display())))?;
    let mut map = HashMap::new();
    for (i, line) in text.lines().enumerate().skip(1) {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() != 4 {
            return Err(Error::new(format!("{} line {}: {} fields, expected 4", path.display(), i + 1, f.len())));
        }
        let va = crate::xmap::parse_address(f[2])?;
        map.insert((f[1].to_string(), va), (f[0].to_string(), f[3] == "-"));
    }
    Ok(Lineages(map))
}

/// Why a pair of partners cannot be judged by lineage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unjudged {
    /// One partner is a lineage of one: nothing says it is matched to anything.
    LineageOfOne,
    /// A PS3 and an Xbox partner: before these pairs, they share a lineage only through the PC, so two
    /// partners of an unmatched PC function never could agree. Judged by [`super::crosscheck`] instead.
    PsXboxFamily,
}

/// The verdict of one pair of partners.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Agree,
    Disagree,
    Unjudged(Unjudged),
}

/// The platform family of a build: `ps3`, `xbox` (the Xbox 360 builds) or `pc`.
pub fn family(build: &str) -> Result<&'static str, Error> {
    if build.starts_with("ps3-") {
        Ok("ps3")
    } else if build.starts_with("x360-") {
        Ok("xbox")
    } else if build.starts_with("pc-") {
        Ok("pc")
    } else {
        Err(Error::new(format!("build {build:?} has no known platform family")))
    }
}

fn judge_partners(lin: &Lineages, a: (&str, u32), b: (&str, u32)) -> Result<Verdict, Error> {
    let get = |(build, va): (&str, u32)| {
        lin.0.get(&(build.to_string(), va)).cloned().ok_or_else(|| Error::new(format!("{build} 0x{va:08x} is in no lineage")))
    };
    let (na, sa) = get(a)?;
    let (nb, sb) = get(b)?;
    if family(a.0)? != family(b.0)? && family(a.0)? != "pc" && family(b.0)? != "pc" {
        return Ok(Verdict::Unjudged(Unjudged::PsXboxFamily));
    }
    Ok(if sa || sb {
        Verdict::Unjudged(Unjudged::LineageOfOne)
    } else if na == nb {
        Verdict::Agree
    } else {
        Verdict::Disagree
    })
}

/// The cross-build check over every run: the rows of `accepted_all.tsv`, and the counts.
pub struct CrossReport {
    pub text: String,
    /// Per pair of builds: (agree, disagree, unjudged).
    pub counts: BTreeMap<(String, String), (usize, usize, usize)>,
}

/// Judge every accepted pair of every run against its partners of the same first-build function.
/// `runs` maps a run label (its folder) to its accepted pairs.
pub fn cross(runs: &[(String, Vec<Accepted>)], lineages: &Lineages) -> Result<CrossReport, Error> {
    let mut partners: BTreeMap<u32, Vec<(String, u32)>> = BTreeMap::new();
    for (_, accepted) in runs {
        for a in accepted {
            partners.entry(a.pc).or_default().push((a.x_build.clone(), a.x));
        }
    }
    let mut counts: BTreeMap<(String, String), (usize, usize, usize)> = BTreeMap::new();
    let mut text = String::from("run\tpc\tx\tx_build\tround\tsplit\tsupports\tcross_verdicts\n");
    for (label, accepted) in runs {
        for a in accepted {
            let mut verdicts = Vec::new();
            for (build, x) in partners.get(&a.pc).into_iter().flatten() {
                if *build == a.x_build {
                    continue;
                }
                let v = judge_partners(lineages, (a.x_build.as_str(), a.x), (build.as_str(), *x))?;
                let key = if a.x_build <= *build { (a.x_build.clone(), build.clone()) } else { (build.clone(), a.x_build.clone()) };
                let slot = counts.entry(key).or_insert((0, 0, 0));
                match v {
                    Verdict::Agree => slot.0 += 1,
                    Verdict::Disagree => slot.1 += 1,
                    Verdict::Unjudged(_) => slot.2 += 1,
                }
                verdicts.push(format!("{build} 0x{x:08x} {v:?}"));
            }
            let _ = writeln!(
                text,
                "{label}\t0x{:08x}\t0x{:08x}\t{}\t{}\t{}\t{}\t{}",
                a.pc,
                a.x,
                a.x_build,
                a.round,
                a.split,
                a.supports,
                verdicts.join(" ; ")
            );
        }
    }
    Ok(CrossReport { text, counts })
}

/// The Xbox 360 builds a strict pair must cover, in the order the strict file lists them.
pub const XBOX_BUILDS: [&str; 3] = ["x360-preview-final", "x360-preview-profile", "x360-retail"];

/// A PC function strict on the three Xbox builds: its partner in each, with the run it came from.
#[derive(Clone, Debug)]
pub struct StrictRow {
    pub pc: u32,
    pub x_build: String,
    pub x: u32,
    pub run: String,
    pub round: usize,
    pub split: String,
    pub supports: String,
}

/// The strict pairs of all runs, and the PC functions that were not strict with the reason.
pub struct StrictReport {
    pub rows: Vec<StrictRow>,
    /// PC functions with a partner in all three Xbox builds (before the agreement checks).
    pub covered: usize,
    /// PC functions that are strict.
    pub strict: usize,
    /// Covered PC functions whose partners disagree in lineage.
    pub contradicted: usize,
    /// Covered PC functions with more than one partner in one Xbox build.
    pub two_in_one_build: usize,
    /// Covered PC functions with a pair whose only witnesses are calls.
    pub only_calls: usize,
}

/// The strict pairs: a PC function whose three Xbox builds each give it one partner (in any run), whose
/// partners do not contradict each other by lineage (agree, or unjudged), and whose every pair has at least
/// two witnesses with one of them not a call (any split but `two calls`). `runs` are labelled by their
/// folder path, so the job round is in the label.
pub fn strict(runs: &[(String, Vec<Accepted>)], lineages: &Lineages) -> Result<StrictReport, Error> {
    let mut by_pc: BTreeMap<u32, Vec<StrictRow>> = BTreeMap::new();
    for (label, accepted) in runs {
        for a in accepted {
            by_pc.entry(a.pc).or_default().push(StrictRow {
                pc: a.pc,
                x_build: a.x_build.clone(),
                x: a.x,
                run: label.clone(),
                round: a.round,
                split: a.split.clone(),
                supports: a.supports.clone(),
            });
        }
    }
    let mut report = StrictReport { rows: Vec::new(), covered: 0, strict: 0, contradicted: 0, two_in_one_build: 0, only_calls: 0 };
    for (_, rows) in by_pc {
        // One Xbox row per build: the latest run of the build (the rows are in run order).
        let per_build: Vec<Option<&StrictRow>> = XBOX_BUILDS.iter().map(|b| rows.iter().rev().find(|r| r.x_build == *b)).collect();
        if per_build.iter().any(|r| r.is_none()) {
            continue;
        }
        let chosen: Vec<&StrictRow> = per_build.into_iter().flatten().collect();
        report.covered += 1;
        let two_in_one = XBOX_BUILDS.iter().any(|b| rows.iter().filter(|r| r.x_build == *b).map(|r| r.x).collect::<BTreeSet<_>>().len() > 1);
        if two_in_one {
            report.two_in_one_build += 1;
            continue;
        }
        let partners: Vec<(&str, u32)> = chosen.iter().map(|r| (r.x_build.as_str(), r.x)).collect();
        if !non_contradicting(lineages, &partners)? {
            report.contradicted += 1;
            continue;
        }
        if chosen.iter().any(|r| r.split == "two calls") {
            report.only_calls += 1;
            continue;
        }
        report.strict += 1;
        report.rows.extend(chosen.into_iter().cloned());
    }
    Ok(report)
}

/// Whether no two partners (of different builds) disagree by lineage: each agrees or is unjudged.
fn non_contradicting(lineages: &Lineages, partners: &[(&str, u32)]) -> Result<bool, Error> {
    for (i, &a) in partners.iter().enumerate() {
        for &b in &partners[i + 1..] {
            if judge_partners(lineages, a, b)? == Verdict::Disagree {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// The strict rows as a table: one row per PC function and Xbox build.
pub fn strict_text(report: &StrictReport) -> String {
    let mut t = String::from("pc\tx_build\tx\trun\tround\tsplit\tsupports\n");
    for r in &report.rows {
        let _ = writeln!(t, "0x{:08x}\t{}\t0x{:08x}\t{}\t{}\t{}\t{}", r.pc, r.x_build, r.x, r.run, r.round, r.split, r.supports);
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lineages(rows: &[(&str, &str, u32, &str)]) -> Lineages {
        Lineages(rows.iter().map(|&(l, b, va, j)| ((b.to_string(), va), (l.to_string(), j == "-"))).collect())
    }

    #[test]
    fn partners_in_one_lineage_agree_and_separate_multi_function_lineages_disagree() {
        let lin = lineages(&[
            ("p:1", "x360-retail", 10, "bytes"),
            ("p:1", "x360-preview-profile", 20, "string"),
            ("q:5", "x360-retail", 11, "bytes"),
            ("s:7", "ps3-v100", 30, "-"),
        ]);
        assert_eq!(judge_partners(&lin, ("x360-retail", 10), ("x360-preview-profile", 20)).unwrap(), Verdict::Agree);
        assert_eq!(judge_partners(&lin, ("x360-retail", 11), ("x360-preview-profile", 20)).unwrap(), Verdict::Disagree);
        assert_eq!(judge_partners(&lin, ("x360-retail", 10), ("ps3-v100", 30)).unwrap(), Verdict::Unjudged(Unjudged::PsXboxFamily));
    }

    #[test]
    fn a_partner_in_no_lineage_is_an_error() {
        let lin = lineages(&[]);
        assert!(judge_partners(&lin, ("x360-retail", 10), ("ps3-v100", 30)).is_err());
    }

    fn run(label: &str, pc: u32, x: u32, x_build: &str, split: &str) -> (String, Vec<Accepted>) {
        let accepted = Accepted { pc, x, x_build: x_build.to_string(), round: 1, split: split.to_string(), supports: String::new() };
        (label.to_string(), vec![accepted])
    }

    fn xbox_lineage(partners: [u32; 3]) -> Lineages {
        lineages(&[
            ("p:1", "x360-retail", partners[0], "bytes"),
            ("p:1", "x360-preview-profile", partners[1], "bytes"),
            ("p:1", "x360-preview-final", partners[2], "bytes"),
        ])
    }

    #[test]
    fn a_function_with_one_agreeing_partner_per_xbox_build_is_strict() {
        let lin = xbox_lineage([10, 20, 30]);
        let runs = vec![
            run("proposals3/pc-v10__x360-retail", 1, 10, "x360-retail", "two items"),
            run("proposals4/pc-v10__x360-preview-profile", 1, 20, "x360-preview-profile", "item and shape"),
            run("proposals4/pc-v10__x360-preview-final", 1, 30, "x360-preview-final", "item and call"),
        ];
        let report = strict(&runs, &lin).unwrap();
        assert_eq!((report.covered, report.strict, report.rows.len()), (1, 1, 3));
    }

    #[test]
    fn a_pair_of_two_calls_a_missing_build_and_a_disagreeing_partner_each_keep_a_function_out() {
        let lin = xbox_lineage([10, 20, 30]);
        let two_calls = vec![
            run("proposals3/pc-v10__x360-retail", 1, 10, "x360-retail", "two items"),
            run("proposals4/pc-v10__x360-preview-profile", 1, 20, "x360-preview-profile", "two calls"),
            run("proposals4/pc-v10__x360-preview-final", 1, 30, "x360-preview-final", "item and call"),
        ];
        let report = strict(&two_calls, &lin).unwrap();
        assert_eq!((report.covered, report.strict, report.only_calls), (1, 0, 1));
        let missing = vec![run("proposals3/pc-v10__x360-retail", 1, 10, "x360-retail", "two items")];
        assert_eq!(strict(&missing, &lin).unwrap().covered, 0, "a function needs all three Xbox builds");
        let disagreeing = vec![
            run("proposals3/pc-v10__x360-retail", 1, 10, "x360-retail", "two items"),
            run("proposals4/pc-v10__x360-preview-profile", 1, 20, "x360-preview-profile", "two items"),
            run("proposals4/pc-v10__x360-preview-final", 1, 40, "x360-preview-final", "two items"),
        ];
        let lin2 = lineages(&[
            ("p:1", "x360-retail", 10, "bytes"),
            ("p:1", "x360-preview-profile", 20, "bytes"),
            ("q:2", "x360-preview-final", 40, "bytes"),
            ("q:2", "x360-retail", 11, "bytes"),
        ]);
        let report = strict(&disagreeing, &lin2).unwrap();
        assert_eq!((report.covered, report.contradicted, report.strict), (1, 1, 0));
    }
}
