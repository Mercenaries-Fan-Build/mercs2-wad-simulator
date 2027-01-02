//! Accepting proposed pairs: which rows of `propose-cross`'s strict file join the lineages, and which are
//! held back, each with its reason. `exemap lineages --proposed` then joins the rows that join.
//!
//! **Unit.** The PC function. A row of the strict file is one PC function and its partner in one Xbox build. The
//! Xbox builds are joined to one another by the matches, so a PC function joined to one build and held in another
//! would still reach the held build through the match. A PC function is therefore held or joined as a whole:
//! every row of a held PC function is held, except the rows reviewed `same`, which join by themselves.
//!
//! **Rules.** A row is held by the first of these that applies, and the reason names it:
//! * `Reviewed`: the reviewed list says `refused` or `open` for the row ([`parse_reviewed`]).
//! * `Size`: the PC / Xbox size ratio is outside [`SIZE_RATIO_MIN`]..=[`SIZE_RATIO_MAX`], unless the PC function
//!   is a forwarder ([`is_forwarder`]).
//! * `Twin`: the pair shares no unique string or constant, and one of its two functions has a twin in its build:
//!   a function whose direct calls differ from it by at most one call on each side, a size within the twin
//!   ratios, and a shape cosine of at least [`TWIN_SIMILARITY`] ([`best_twin`], [`CallRule::AtMostOneCall`]).
//! * `LeansOn`: after the rules above, fewer than [`COUNTING_WITNESSES`] witnesses count. A call witness through
//!   a held row does not count.
//! * `Sibling`: another row of the same PC function is held ([`spread_to_siblings`]).
//!
//! `LeansOn` and `Sibling` repeat together until nothing changes ([`propagate`]): a held row holds its PC
//! function, and a PC function held that way can make a row of another PC function lean.
//!
//! A reviewed `same` lets a row past the size and twin rules, keeps it from `LeansOn` and from `Sibling`; it does
//! not lift a `refused` or `open` hold on its PC function, and a `same` with a `refused` or `open` sibling is an
//! error ([`check_same_siblings`]). [`refused_joined`] checks the lineages afterwards.
//!
//! **Witnesses not followed.** An order or shape witness leans on the two ends of its gap. `propose` writes the
//! gap's counts but not its ends, so such a witness cannot be checked against held rows.
//! [`Accepted::unfollowed`] lists the joined rows of round 2 or later that have one.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::path::Path;

use crate::images::Images;
use crate::lineages::PairKey;
use crate::propose::judge::{shared_unique_constants, shared_unique_strings, Build};
use crate::propose::offsets::Source;
use crate::propose::reading::{read_build, Function};
use crate::propose::shape::{self, cosine};
use crate::xmap::{parse_address, MatchesDir, Pairs};
use crate::Error;

/// The header of the strict file, as `propose::cross::strict_text` writes it.
pub const STRICT_HEADER: &str = "pc\tx_build\tx\trun\tround\tsplit\tsupports";
/// The header of the reviewed list (`data/reviewed_proposals.tsv`).
pub const REVIEWED_HEADER: &str = "pc\tx_build\tx\tverdict\thow_known\treason";
/// The header of the joined pairs file, which `exemap lineages --proposed` reads.
pub const JOINED_HEADER: &str = "image_a\tfunction_a\timage_b\tfunction_b\tevidence\tsupports";
/// The header of the held pairs file.
pub const HELD_HEADER: &str = "image_a\tfunction_a\timage_b\tfunction_b\treason";
/// The evidence word every joined row carries.
pub const PROPOSED_EVIDENCE: &str = "proposed";

/// The PC / Xbox size ratio a row may have. Measured on the 8,462 non-forwarder known matches of `exemap match`
/// between the PC build and the three Xbox builds: 7,980 (94.3%) lie in 0.3 to 1.8, and 8,090 (95.6%) in 0.3 to
/// 1.99. The bound is 1.8; 1.99 would release 110 more of the known matches.
pub const SIZE_RATIO_MIN: f64 = 0.3;
/// See [`SIZE_RATIO_MIN`].
pub const SIZE_RATIO_MAX: f64 = 1.8;
/// The copy protection's section: the SecuROM VM partition, which the corpus indexes as `ghidra/pc-v10/0x02xxxxxx`.
/// A thunk into it is a forwarder, a jump to the real body that stands there.
pub const PROTECTION_SECTION: Range<u32> = 0x0200_0000..0x0300_0000;
/// The distance in bytes within which a function's twin must lie, in its own build.
pub const TWIN_WINDOW: u32 = 0x20000;
/// A twin's size relative to the function's own size, from below.
pub const TWIN_SIZE_RATIO_MIN: f64 = 0.8;
/// A twin's size relative to the function's own size, from above.
pub const TWIN_SIZE_RATIO_MAX: f64 = 1.25;
/// The shape cosine at which two functions of one build count as twins, their bodies agreeing to 95%. This is a
/// choice, not a gap: the measurement has none at this value. On the rows no unique item protects, the best twin
/// cosines (under the chosen call rule) fall 24 in 0.90 to 0.95, 33 in 0.95 to 0.99 and 57 at 0.99 or more.
pub const TWIN_SIMILARITY: f32 = 0.95;
/// The witnesses a row needs to join.
pub const COUNTING_WITNESSES: usize = 2;

/// A row of the lineage join's key: the PC function, the Xbox build, and the Xbox function.
pub type RowKey = (u32, String, u32);

/// One witness of a strict row, as far as the rules need it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Witness {
    /// A call through the known pair `origin` (the PC address, the Xbox address).
    Call { origin: (u32, u32) },
    /// A string or a constant both functions hold alone: an item of the pair.
    Item,
    /// The pair sits in an order gap, whose ends are not written.
    Order,
    /// The pair is a mutual best by shape, whose stretch's ends are not written.
    Shape,
}

/// One row of the strict file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StrictRow {
    pub pc: u32,
    pub x_build: String,
    pub x: u32,
    pub run: String,
    pub round: usize,
    pub split: String,
    pub supports: String,
    pub witnesses: Vec<Witness>,
}

/// A reviewed verdict on one row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The two functions are the same; the size and twin rules do not hold this row back.
    Same,
    /// The pair is wrong; it is held whatever the rules say.
    Refused,
    /// The pair is not decided; it is held whatever the rules say.
    Open,
}

/// One row of the reviewed list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reviewed {
    pub verdict: Verdict,
    pub how_known: String,
    pub reason: String,
}

/// Why a row is held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldKind {
    Reviewed,
    Size,
    Twin,
    LeansOn,
    /// Another build of the same PC function is held, and the PC function is held as a whole.
    Sibling,
}

impl HoldKind {
    pub fn name(self) -> &'static str {
        match self {
            HoldKind::Reviewed => "reviewed",
            HoldKind::Size => "size",
            HoldKind::Twin => "twin",
            HoldKind::LeansOn => "leans on",
            HoldKind::Sibling => "sibling",
        }
    }
}

/// How the twin rule decides that two functions of one build call the same things. Index into
/// [`Measure::twins`] is the rule's position in [`CallRule::ALL`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallRule {
    /// The shape alone: the offsets and small numbers, the calls not read.
    Ignore,
    /// The two functions have the same set of direct callees.
    SameCallees,
    /// The two lists of call sites differ by at most one call on each side (see [`calls_differ_by_at_most_one`]).
    AtMostOneCall,
}

impl CallRule {
    pub const ALL: [CallRule; 3] = [CallRule::Ignore, CallRule::SameCallees, CallRule::AtMostOneCall];
    /// The rule the join uses. Its index in [`CallRule::ALL`].
    pub const CHOSEN: usize = 2;
}

/// The best twin on each side of a pair under one rule: the shape cosine and the twin's address.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Twins {
    pub pc: Option<(f32, u32)>,
    pub x: Option<(f32, u32)>,
}

/// A held row and its reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub kind: HoldKind,
    pub reason: String,
}

/// What the rules measured for one pair.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measure {
    /// The PC function is a forwarder: a thunk into the copy protection.
    pub forwarder: bool,
    /// PC size divided by Xbox size; infinite when the Xbox function has no size.
    pub size_ratio: f64,
    /// The pair shares a unique string or constant.
    pub shared_items: bool,
    /// The best twins on each side under each [`CallRule`], in [`CallRule::ALL`] order.
    pub twins: [Twins; 3],
}

impl Measure {
    /// The best twin cosine of the chosen rule's twins, the higher side (0 when neither side has a twin).
    pub fn best_similarity(&self) -> f32 {
        let t = self.twins[CallRule::CHOSEN];
        [t.pc, t.x].iter().flatten().map(|(c, _)| *c).fold(0.0, f32::max)
    }
}

/// One row with its measurement and its verdict.
#[derive(Clone, Debug, PartialEq)]
pub struct Judged {
    pub row: StrictRow,
    pub measure: Measure,
    pub held: Option<Held>,
}

/// The two builds of one run, with their shapes attached under the chosen source.
pub struct BuildPair {
    pub pc: Build,
    pub x: Build,
}

/// What the rules cost on the known matches: how many of them the size and twin rules would hold.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KnownCost {
    pub pairs: usize,
    pub forwarders: usize,
    /// Non-forwarders whose size ratio is inside the rule.
    pub size_inside: usize,
    /// Non-forwarders whose size ratio is inside 0.3 to 1.99, the wider band the first measurement read.
    pub size_inside_wide: usize,
    pub held_size: usize,
    pub held_twin: usize,
    /// The twin holds under each [`CallRule`], in [`CallRule::ALL`] order (the join uses the chosen one).
    pub held_twin_by_rule: [usize; 3],
    pub held_both: usize,
    pub held: usize,
}

/// The result of [`accept`].
#[derive(Clone, Debug)]
pub struct Accepted {
    pub pc_image: String,
    pub rows: Vec<Judged>,
    /// Passes of the spread-and-lean loop, the last one finding nothing.
    pub lean_passes: usize,
    pub known: KnownCost,
    /// The twin holds of the rows the rules reach, by rule in [`CallRule::ALL`] order: the rows, and the PC
    /// functions among them. A row counts when no size or reviewed hold comes first.
    pub twin_by_rule: [TwinCount; 3],
}

/// How many rows and PC functions a twin rule holds directly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TwinCount {
    pub rows: usize,
    pub pcs: usize,
}

impl Accepted {
    pub fn held_count(&self, kind: HoldKind) -> usize {
        self.rows.iter().filter(|j| j.held.as_ref().is_some_and(|h| h.kind == kind)).count()
    }

    pub fn joined_count(&self) -> usize {
        self.rows.iter().filter(|j| j.held.is_none()).count()
    }

    /// The PC functions that are forwarders, once each.
    pub fn forwarder_pcs(&self) -> usize {
        self.rows.iter().filter(|j| j.measure.forwarder).map(|j| j.row.pc).collect::<BTreeSet<_>>().len()
    }

    /// The joined rows of round 2 or later with an order or shape witness, whose gap ends are not written.
    pub fn unfollowed(&self) -> Vec<&Judged> {
        self.rows
            .iter()
            .filter(|j| j.held.is_none() && j.row.round >= 2)
            .filter(|j| j.row.witnesses.iter().any(|w| matches!(w, Witness::Order | Witness::Shape)))
            .collect()
    }
}

/// Split a supports cell into its witnesses. Witnesses are joined by ` ; `, and a string witness is quoted,
/// so the separator inside quotes is part of the string.
pub fn split_witnesses(supports: &str) -> Vec<&str> {
    let bytes = supports.as_bytes();
    let mut out = Vec::new();
    let (mut start, mut i, mut in_quote, mut escaped) = (0, 0, false, false);
    while i < bytes.len() {
        let c = bytes[i];
        if in_quote {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == b'"' {
                in_quote = false;
            }
        } else if c == b'"' {
            in_quote = true;
        } else if bytes[i..].starts_with(b" ; ") {
            out.push(&supports[start..i]);
            i += 3;
            start = i;
            continue;
        }
        i += 1;
    }
    out.push(&supports[start..]);
    out
}

/// Read the witnesses of a supports cell. A call witness must name the known pair it goes through, in its
/// last bracket as `[0x<pc>-><x>]`.
pub fn parse_witnesses(supports: &str) -> Result<Vec<Witness>, Error> {
    split_witnesses(supports).into_iter().map(parse_witness).collect()
}

fn parse_witness(w: &str) -> Result<Witness, Error> {
    let (kind, rest) = w.split_once(':').ok_or_else(|| Error::new(format!("witness {w:?} has no kind")))?;
    match kind {
        "string" | "constant" => Ok(Witness::Item),
        "order" => Ok(Witness::Order),
        "shape" => Ok(Witness::Shape),
        "call" => {
            let (Some(open), Some(close)) = (rest.rfind('['), rest.rfind(']')) else {
                return Err(Error::new(format!("call witness {w:?} names no known pair")));
            };
            let (a, b) = rest[open + 1..close]
                .split_once("->")
                .ok_or_else(|| Error::new(format!("call witness {w:?}: its pair is not 0x<pc>->0x<x>")))?;
            Ok(Witness::Call { origin: (parse_address(a)?, parse_address(b)?) })
        }
        other => Err(Error::new(format!("witness kind {other:?} is of no known form"))),
    }
}

/// Parse the strict file (header [`STRICT_HEADER`]). Fails on a malformed row, a row with fewer than
/// [`COUNTING_WITNESSES`] witnesses, and a second row for one PC function and Xbox build.
pub fn parse_strict(text: &str, what: &str) -> Result<Vec<StrictRow>, Error> {
    let mut lines = text.lines();
    let header = lines.next().ok_or_else(|| Error::new(format!("{what}: empty")))?;
    if header != STRICT_HEADER {
        return Err(Error::new(format!("{what}: header {header:?} is not {STRICT_HEADER:?}")));
    }
    let mut rows: Vec<StrictRow> = Vec::new();
    let mut seen: BTreeSet<(u32, String)> = BTreeSet::new();
    for (i, line) in lines.enumerate() {
        let n = i + 2;
        let at = |m: String| Error::new(format!("{what} line {n}: {m}"));
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() != 7 {
            return Err(at(format!("{} fields, expected 7", f.len())));
        }
        let pc = parse_address(f[0]).map_err(|e| at(e.to_string()))?;
        let x = parse_address(f[2]).map_err(|e| at(e.to_string()))?;
        let round: usize = f[4].parse().map_err(|e| at(format!("round: {e}")))?;
        let witnesses = parse_witnesses(f[6]).map_err(|e| at(e.to_string()))?;
        if witnesses.len() < COUNTING_WITNESSES {
            return Err(at(format!("{} witnesses, expected at least {COUNTING_WITNESSES}", witnesses.len())));
        }
        if !seen.insert((pc, f[1].to_string())) {
            return Err(at(format!("PC 0x{pc:08x} has a second row for {}", f[1])));
        }
        rows.push(StrictRow {
            pc,
            x_build: f[1].to_string(),
            x,
            run: f[3].to_string(),
            round,
            split: f[5].to_string(),
            supports: f[6].to_string(),
            witnesses,
        });
    }
    Ok(rows)
}

/// Parse the reviewed list (header [`REVIEWED_HEADER`]). Fails on a malformed row, a verdict that is not
/// `same`, `refused` or `open`, an empty `how_known` or `reason`, and a row listed twice.
pub fn parse_reviewed(text: &str, what: &str) -> Result<BTreeMap<RowKey, Reviewed>, Error> {
    let mut lines = text.lines();
    let header = lines.next().ok_or_else(|| Error::new(format!("{what}: empty")))?;
    if header != REVIEWED_HEADER {
        return Err(Error::new(format!("{what}: header {header:?} is not {REVIEWED_HEADER:?}")));
    }
    let mut out = BTreeMap::new();
    for (i, line) in lines.enumerate() {
        let n = i + 2;
        let at = |m: String| Error::new(format!("{what} line {n}: {m}"));
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() != 6 {
            return Err(at(format!("{} fields, expected 6", f.len())));
        }
        let pc = parse_address(f[0]).map_err(|e| at(e.to_string()))?;
        let x = parse_address(f[2]).map_err(|e| at(e.to_string()))?;
        let verdict = match f[3] {
            "same" => Verdict::Same,
            "refused" => Verdict::Refused,
            "open" => Verdict::Open,
            other => return Err(at(format!("verdict {other:?} is not same, refused or open"))),
        };
        if f[1].trim().is_empty() || f[4].trim().is_empty() || f[5].trim().is_empty() {
            return Err(at("x_build, how_known and reason must not be empty".into()));
        }
        let reviewed = Reviewed { verdict, how_known: f[4].to_string(), reason: f[5].to_string() };
        if out.insert((pc, f[1].to_string(), x), reviewed).is_some() {
            return Err(at("the row is listed twice".into()));
        }
    }
    Ok(out)
}

/// One joined pair of a joined file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinedPair {
    pub image_a: String,
    pub function_a: u32,
    pub image_b: String,
    pub function_b: u32,
    pub supports: String,
}

/// Parse a joined file (header [`JOINED_HEADER`]); every row's evidence must be [`PROPOSED_EVIDENCE`].
pub fn parse_joined(text: &str, what: &str) -> Result<Vec<JoinedPair>, Error> {
    let mut lines = text.lines();
    let header = lines.next().ok_or_else(|| Error::new(format!("{what}: empty")))?;
    if header != JOINED_HEADER {
        return Err(Error::new(format!("{what}: header {header:?} is not {JOINED_HEADER:?}")));
    }
    let mut out = Vec::new();
    for (i, line) in lines.enumerate() {
        let n = i + 2;
        let at = |m: String| Error::new(format!("{what} line {n}: {m}"));
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() != 6 {
            return Err(at(format!("{} fields, expected 6", f.len())));
        }
        if f[4] != PROPOSED_EVIDENCE {
            return Err(at(format!("evidence {:?} is not {PROPOSED_EVIDENCE:?}", f[4])));
        }
        out.push(JoinedPair {
            image_a: f[0].to_string(),
            function_a: parse_address(f[1]).map_err(|e| at(e.to_string()))?,
            image_b: f[2].to_string(),
            function_b: parse_address(f[3]).map_err(|e| at(e.to_string()))?,
            supports: f[5].to_string(),
        });
    }
    Ok(out)
}

/// The joined pairs as the matches `exemap lineages` joins: one pair each, evidence `proposed`. Each row is
/// its own pairs entry, so a function two rows name is a contradiction, as it would be between matches.
pub fn proposed_matches(pairs: &[JoinedPair]) -> Vec<Pairs> {
    pairs
        .iter()
        .map(|p| Pairs {
            image_a: p.image_a.clone(),
            image_b: p.image_b.clone(),
            pairs: vec![(p.function_a, p.function_b)],
            evidence: vec![vec![crate::matcher::Evidence::Proposed]],
        })
        .collect()
}

/// The joined rows as a joined file.
pub fn joined_text(acc: &Accepted) -> String {
    let mut t = format!("{JOINED_HEADER}\n");
    for j in acc.rows.iter().filter(|j| j.held.is_none()) {
        t.push_str(&format!(
            "{}\t0x{:08x}\t{}\t0x{:08x}\t{PROPOSED_EVIDENCE}\t{}\n",
            acc.pc_image, j.row.pc, j.row.x_build, j.row.x, j.row.supports
        ));
    }
    t
}

/// The held rows as a held file, each with its reason.
pub fn held_text(acc: &Accepted) -> String {
    let mut t = format!("{HELD_HEADER}\n");
    for j in acc.rows.iter() {
        if let Some(h) = &j.held {
            t.push_str(&format!(
                "{}\t0x{:08x}\t{}\t0x{:08x}\t{}: {}\n",
                acc.pc_image,
                j.row.pc,
                j.row.x_build,
                j.row.x,
                h.kind.name(),
                h.reason
            ));
        }
    }
    t
}

/// The PC image every strict row names in its run (`proposals4/pc-v10__x360-retail` names `pc-v10`).
/// Fails when the rows name more than one.
pub fn pc_image(rows: &[StrictRow]) -> Result<String, Error> {
    let mut images: BTreeSet<&str> = BTreeSet::new();
    for r in rows {
        let name = r.run.rsplit('/').next().unwrap_or(&r.run);
        let (pc, _) = name.split_once("__").ok_or_else(|| Error::new(format!("run {:?} is not named <pc>__<x>", r.run)))?;
        images.insert(pc);
    }
    match images.len() {
        1 => Ok(images.into_iter().next().unwrap_or_default().to_string()),
        0 => Err(Error::new("the strict file has no rows")),
        _ => Err(Error::new(format!("the strict file names more than one PC build: {images:?}"))),
    }
}

/// The known matches of `dir` between `pc_image` and the Xbox builds, as (PC, Xbox build, Xbox) rows, and how
/// many were left out because the reviewed refused list holds them (the same pairs `exemap lineages` leaves out).
pub fn known_pairs(dir: &MatchesDir, pc_image: &str, x_builds: &[String], refused: &BTreeSet<PairKey>) -> (Vec<(u32, String, u32)>, usize) {
    let mut out = Vec::new();
    let mut left_out = 0;
    for p in &dir.pairs {
        for &(a, b) in &p.pairs {
            let key: PairKey = (p.image_a.clone(), a, p.image_b.clone(), b);
            let (pc, x_build, x) = if p.image_a == pc_image {
                (a, &p.image_b, b)
            } else if p.image_b == pc_image {
                (b, &p.image_a, a)
            } else {
                continue;
            };
            if !x_builds.iter().any(|known| known == x_build) {
                continue;
            }
            if refused.contains(&key) {
                left_out += 1;
            } else {
                out.push((pc, x_build.clone(), x));
            }
        }
    }
    (out, left_out)
}

/// Load a run's two builds: the PC build and one Xbox build, each from `<image_id>.functions.jsonl` in
/// `functions` and `<image_id>.hashes.jsonl` in `hashes`, with the shapes weighed over both under `source`.
pub fn load_pair(functions: &Path, hashes: &Path, pc_image: &str, x_image: &str, source: Source, images: &Images) -> Result<BuildPair, Error> {
    let export = |dir: &Path, id: &str, suffix: &str| dir.join(format!("{id}.{suffix}"));
    let mut pc_list = read_build(&export(functions, pc_image, "functions.jsonl"), &export(hashes, pc_image, "hashes.jsonl"), pc_image, images)?;
    let mut x_list = read_build(&export(functions, x_image, "functions.jsonl"), &export(hashes, x_image, "hashes.jsonl"), x_image, images)?;
    shape::attach(source, &mut [&mut pc_list, &mut x_list]);
    Ok(BuildPair { pc: Build::new(pc_image, pc_list), x: Build::new(x_image, x_list) })
}

/// Whether the function is a forwarder: a thunk whose jump lands in the copy protection's section. The thunk
/// flag is the test. The decompiler's "could not recover jumptable" warning also marks large switch functions,
/// so it does not single out forwarders.
pub fn is_forwarder(f: &Function) -> bool {
    f.thunk_target.is_some_and(|t| PROTECTION_SECTION.contains(&t))
}

fn twin_size_ok(a: u32, b: u32) -> bool {
    if a == 0 {
        return false;
    }
    let ratio = b as f64 / a as f64;
    (TWIN_SIZE_RATIO_MIN..=TWIN_SIZE_RATIO_MAX).contains(&ratio)
}

/// Whether two sorted lists of call sites differ by at most one call on each side: each list may hold one call the
/// other does not, counting repeats (a callee called twice is two call sites). Two lists that differ by one
/// replacement or one addition are twins; two replacements are not.
pub fn calls_differ_by_at_most_one(a: &[u32], b: &[u32]) -> bool {
    let (mut i, mut j, mut only_a, mut only_b) = (0, 0, 0usize, 0usize);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => {
                only_a += 1;
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                only_b += 1;
                j += 1;
            }
            std::cmp::Ordering::Equal => {
                i += 1;
                j += 1;
            }
        }
    }
    only_a += a.len() - i;
    only_b += b.len() - j;
    only_a <= 1 && only_b <= 1
}

/// Whether the candidate `g` calls what `f` calls, under `rule`.
fn same_calls(f: &Function, g: &Function, rule: CallRule) -> bool {
    match rule {
        CallRule::Ignore => true,
        CallRule::SameCallees => g.callees == f.callees,
        CallRule::AtMostOneCall => calls_differ_by_at_most_one(&f.call_sites, &g.call_sites),
    }
}

/// The best twin of the function at `va` in its build under `rule`: the candidate within [`TWIN_WINDOW`] bytes
/// whose size is within the twin size ratios, whose calls agree under the rule, and whose shape cosine is
/// highest. Returns the cosine and the candidate's address. The shape holds the offsets and small numbers only,
/// not the calls, so the shape alone does not make two functions the same: the calls must agree too.
pub fn best_twin(build: &Build, va: u32, rule: CallRule) -> Option<(f32, u32)> {
    let f = build.get(va);
    let lo = build.functions.partition_point(|g| g.va < va.saturating_sub(TWIN_WINDOW));
    let hi = build.functions.partition_point(|g| g.va <= va.saturating_add(TWIN_WINDOW));
    build.functions[lo..hi]
        .iter()
        .filter(|g| g.va != va && twin_size_ok(f.size, g.size) && same_calls(f, g, rule))
        .map(|g| (cosine(&f.shape, &g.shape), g.va))
        .fold(None, |best: Option<(f32, u32)>, c| match best {
            Some(b) if b.0 >= c.0 => Some(b),
            _ => Some(c),
        })
}

/// Measure one row's pair: the forwarder, the size ratio, the shared unique items, and the twins of both sides.
pub fn measure(pair: &BuildPair, pc_va: u32, x_va: u32) -> Result<Measure, Error> {
    let a = pair.pc.get_checked(pc_va)?;
    let b = pair.x.get_checked(x_va)?;
    let shared_items = !shared_unique_strings(&pair.pc, &pair.x, a, b).is_empty()
        || !shared_unique_constants(&pair.pc, &pair.x, a, b).is_empty();
    Ok(Measure {
        forwarder: is_forwarder(a),
        size_ratio: if b.size == 0 { f64::INFINITY } else { a.size as f64 / b.size as f64 },
        shared_items,
        twins: CallRule::ALL.map(|rule| Twins { pc: best_twin(&pair.pc, pc_va, rule), x: best_twin(&pair.x, x_va, rule) }),
    })
}

fn size_inside(ratio: f64) -> bool {
    (SIZE_RATIO_MIN..=SIZE_RATIO_MAX).contains(&ratio)
}

fn size_held(m: &Measure) -> bool {
    !m.forwarder && !size_inside(m.size_ratio)
}

/// The twin that holds a pair under the rule at `rule` (an index into [`CallRule::ALL`]), if any: the side it sits
/// on, its shape cosine and its address. A pair with a unique shared string or constant is no twin hold.
fn twin_hold(m: &Measure, rule: usize) -> Option<(&'static str, f32, u32)> {
    if m.shared_items {
        return None;
    }
    let t = m.twins[rule];
    let best = match (t.pc, t.x) {
        (Some(p), Some(x)) if x.0 > p.0 => Some(("Xbox", x)),
        (Some(p), _) => Some(("PC", p)),
        (None, Some(x)) => Some(("Xbox", x)),
        (None, None) => None,
    };
    best.filter(|(_, (cos, _))| *cos >= TWIN_SIMILARITY).map(|(side, (cos, twin))| (side, cos, twin))
}

/// The size and twin rules on one measured pair, in that order.
pub fn rule_hold(m: &Measure) -> Option<Held> {
    if size_held(m) {
        return Some(Held {
            kind: HoldKind::Size,
            reason: format!(
                "PC / Xbox size ratio {:.3} is outside {SIZE_RATIO_MIN} to {SIZE_RATIO_MAX}, and the PC function is no forwarder",
                m.size_ratio
            ),
        });
    }
    if let Some((side, cos, twin)) = twin_hold(m, CallRule::CHOSEN) {
        return Some(Held {
            kind: HoldKind::Twin,
            reason: format!("no unique shared string or constant, and the {side} function has a twin 0x{twin:08x} (shape cosine {cos:.3})"),
        });
    }
    None
}

/// The hold a reviewed verdict gives a row before the rules: `refused` and `open` hold it, `same` lifts the
/// rules, and a row with no verdict is judged by them.
fn direct_hold(verdict: Option<&Reviewed>, m: &Measure) -> Option<Held> {
    let Some(r) = verdict else {
        return rule_hold(m);
    };
    match r.verdict {
        Verdict::Refused => Some(Held { kind: HoldKind::Reviewed, reason: format!("reviewed refused: {}", r.reason) }),
        Verdict::Open => Some(Held { kind: HoldKind::Reviewed, reason: format!("reviewed open: {}", r.reason) }),
        Verdict::Same => None,
    }
}

/// The spread and lean loop. A PC function is held as a whole: once one of its rows is held, every other row of
/// it that is not reviewed `same` is held too ([`spread_to_siblings`]). A row that is not held and is not `same`
/// is held for leaning when fewer than [`COUNTING_WITNESSES`] of its witnesses count: a call through a held row
/// does not count ([`lean_once`]). Each pass spreads, then leans, and the passes repeat until one changes nothing,
/// so a row held by leaning spreads to its PC function, and that can make another row lean. Returns the passes.
pub fn propagate(rows: &[StrictRow], pc_image: &str, held: &mut [Option<Held>], exempt: &[bool]) -> usize {
    let index: HashMap<RowKey, usize> = rows.iter().enumerate().map(|(i, r)| (row_key(r), i)).collect();
    let mut passes = 0;
    loop {
        passes += 1;
        let spread = spread_to_siblings(rows, held, exempt);
        let leaned = lean_once(rows, pc_image, &index, held, exempt);
        if !spread && !leaned {
            return passes;
        }
    }
}

/// Hold every row that shares its PC function with a held row, except the rows reviewed `same`. A row that was
/// itself held by spreading is not a source, so the hold travels from the row that was held on its own merits.
fn spread_to_siblings(rows: &[StrictRow], held: &mut [Option<Held>], exempt: &[bool]) -> bool {
    let mut source: HashMap<u32, usize> = HashMap::new();
    for (i, h) in held.iter().enumerate() {
        if h.as_ref().is_some_and(|h| h.kind != HoldKind::Sibling) {
            source.entry(rows[i].pc).or_insert(i);
        }
    }
    let mut changed = false;
    for i in 0..rows.len() {
        if held[i].is_some() || exempt[i] {
            continue;
        }
        let Some(&s) = source.get(&rows[i].pc) else {
            continue;
        };
        let from = &rows[s];
        let why = held[s].as_ref().map_or_else(String::new, |h| format!("{}: {}", h.kind.name(), h.reason));
        held[i] = Some(Held {
            kind: HoldKind::Sibling,
            reason: format!(
                "PC 0x{:08x} is held through its {} 0x{:08x} row, which is held ({why})",
                rows[i].pc, from.x_build, from.x
            ),
        });
        changed = true;
    }
    changed
}

/// One leaning pass: hold every row that is not held and not `same` and has fewer than [`COUNTING_WITNESSES`]
/// witnesses that count. Returns whether a row was held.
fn lean_once(rows: &[StrictRow], pc_image: &str, index: &HashMap<RowKey, usize>, held: &mut [Option<Held>], exempt: &[bool]) -> bool {
    let mut changed = false;
    for i in 0..rows.len() {
        if held[i].is_some() || exempt[i] {
            continue;
        }
        let row = &rows[i];
        let mut counting = 0;
        let mut through: Option<RowKey> = None;
        for w in &row.witnesses {
            if let Witness::Call { origin } = w {
                let key: RowKey = (origin.0, row.x_build.clone(), origin.1);
                if index.get(&key).is_some_and(|&j| held[j].is_some()) {
                    through.get_or_insert(key);
                    continue;
                }
            }
            counting += 1;
        }
        if counting < COUNTING_WITNESSES {
            if let Some((pc, x_build, x)) = through {
                held[i] = Some(Held {
                    kind: HoldKind::LeansOn,
                    reason: format!("leans on {pc_image}:0x{pc:08x} -> {x_build}:0x{x:08x}, which is held"),
                });
                changed = true;
            }
        }
    }
    changed
}

/// Whether a reviewed row is `refused` or `open` on one PC function as well as `same` on another of its builds:
/// the reviewed list contradicts itself, and the error names both rows.
fn check_same_siblings(reviewed: &BTreeMap<RowKey, Reviewed>) -> Result<(), Error> {
    let mut by_pc: BTreeMap<u32, (Vec<&RowKey>, Vec<&RowKey>)> = BTreeMap::new();
    for (key, r) in reviewed {
        let entry = by_pc.entry(key.0).or_default();
        if r.verdict == Verdict::Same {
            entry.0.push(key);
        } else {
            entry.1.push(key);
        }
    }
    for (pc, (same, held)) in &by_pc {
        if let (Some(s), Some(h)) = (same.first(), held.first()) {
            return Err(Error::new(format!(
                "the reviewed list contradicts itself: pc 0x{pc:08x} is `same` for {} 0x{:08x} and refused or open for {} 0x{:08x}",
                s.1, s.2, h.1, h.2
            )));
        }
    }
    Ok(())
}

/// The rows' key: PC function, Xbox build, Xbox function.
pub fn row_key(r: &StrictRow) -> RowKey {
    (r.pc, r.x_build.clone(), r.x)
}

fn describe(k: &RowKey) -> String {
    format!("pc 0x{:08x} -> {} 0x{:08x}", k.0, k.1, k.2)
}

fn check_reviewed_names(rows: &[StrictRow], reviewed: &BTreeMap<RowKey, Reviewed>) -> Result<(), Error> {
    let keys: HashSet<RowKey> = rows.iter().map(row_key).collect();
    let stale: Vec<String> = reviewed.keys().filter(|k| !keys.contains(*k)).map(describe).collect();
    if stale.is_empty() {
        return Ok(());
    }
    Err(Error::new(format!(
        "the reviewed list holds {} pairs that are no rows of the strict file:\n  {}",
        stale.len(),
        stale.join("\n  ")
    )))
}

fn distinct_x_builds(rows: &[StrictRow]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for r in rows {
        if !out.contains(&r.x_build) {
            out.push(r.x_build.clone());
        }
    }
    out
}

/// Judge every row of the strict file and the known matches. `load` gives a run's builds for one Xbox
/// build; it is called once per Xbox build, so each build is read once.
pub fn accept(
    rows: Vec<StrictRow>,
    pc_image: &str,
    reviewed: &BTreeMap<RowKey, Reviewed>,
    known: &[(u32, String, u32)],
    mut load: impl FnMut(&str) -> Result<BuildPair, Error>,
) -> Result<Accepted, Error> {
    check_reviewed_names(&rows, reviewed)?;
    check_same_siblings(reviewed)?;
    let exempt: Vec<bool> = rows.iter().map(|r| reviewed.get(&row_key(r)).is_some_and(|v| v.verdict == Verdict::Same)).collect();
    let mut measures: Vec<Option<Measure>> = vec![None; rows.len()];
    let mut held: Vec<Option<Held>> = vec![None; rows.len()];
    let mut known_measures = Vec::new();
    for x_build in distinct_x_builds(&rows) {
        let pair = load(&x_build)?;
        for (i, row) in rows.iter().enumerate().filter(|(_, r)| r.x_build == x_build) {
            let m = measure(&pair, row.pc, row.x)?;
            held[i] = direct_hold(reviewed.get(&row_key(row)), &m);
            measures[i] = Some(m);
        }
        for (pc, _, x) in known.iter().filter(|k| k.1 == x_build) {
            known_measures.push(measure(&pair, *pc, *x)?);
        }
    }
    let mut measured: Vec<Measure> = Vec::with_capacity(rows.len());
    for (i, m) in measures.iter().enumerate() {
        let m = m.ok_or_else(|| Error::new(format!("internal: pc 0x{:08x} was not measured", rows[i].pc)))?;
        measured.push(m);
    }
    let twin_by_rule = twin_counts(&rows, reviewed, &measured);
    let lean_passes = propagate(&rows, pc_image, &mut held, &exempt);
    let mut judged = Vec::with_capacity(rows.len());
    for ((row, m), h) in rows.into_iter().zip(measured).zip(held) {
        judged.push(Judged { row, measure: m, held: h });
    }
    Ok(Accepted {
        pc_image: pc_image.to_string(),
        rows: judged,
        lean_passes,
        known: KnownCost::of(&known_measures),
        twin_by_rule,
    })
}

/// The twin holds each rule makes directly: rows with no reviewed verdict, no size hold, and a twin under the rule.
fn twin_counts(rows: &[StrictRow], reviewed: &BTreeMap<RowKey, Reviewed>, measured: &[Measure]) -> [TwinCount; 3] {
    let mut out = [TwinCount::default(); 3];
    for (rule, count) in out.iter_mut().enumerate() {
        let mut pcs: BTreeSet<u32> = BTreeSet::new();
        for (row, m) in rows.iter().zip(measured) {
            if reviewed.contains_key(&row_key(row)) || size_held(m) {
                continue;
            }
            if twin_hold(m, rule).is_some() {
                count.rows += 1;
                pcs.insert(row.pc);
            }
        }
        count.pcs = pcs.len();
    }
    out
}

impl KnownCost {
    /// The cost of the rules on measured known pairs.
    pub fn of(measures: &[Measure]) -> KnownCost {
        let mut c = KnownCost { pairs: measures.len(), ..KnownCost::default() };
        for m in measures {
            if m.forwarder {
                c.forwarders += 1;
            } else {
                c.size_inside += usize::from(size_inside(m.size_ratio));
                c.size_inside_wide += usize::from((0.3..=1.99).contains(&m.size_ratio));
            }
            for (rule, count) in c.held_twin_by_rule.iter_mut().enumerate() {
                *count += usize::from(twin_hold(m, rule).is_some());
            }
            let (s, t) = (size_held(m), twin_hold(m, CallRule::CHOSEN).is_some());
            c.held_size += usize::from(s);
            c.held_twin += usize::from(t);
            c.held_both += usize::from(s && t);
            c.held += usize::from(s || t);
        }
        c
    }
}

/// The reviewed pairs that `refused` or `open` a PC function and one of its builds although the lineages of
/// `exemap lineages --proposed` join the two. Each is described. A reviewed PC function or build function the
/// lineages hold no row for is an error, because the check cannot be made without it.
pub fn refused_joined(rows: &[crate::lineages::Row], pc_image: &str, reviewed: &BTreeMap<RowKey, Reviewed>) -> Result<Vec<String>, Error> {
    let lineage_of: HashMap<(&str, u32), &str> = rows.iter().map(|r| ((r.image_id.as_str(), r.va), r.lineage.as_str())).collect();
    let mut joined = Vec::new();
    for ((pc, x_build, x), r) in reviewed {
        if r.verdict == Verdict::Same {
            continue;
        }
        let verdict = if r.verdict == Verdict::Refused { "refused" } else { "open" };
        let a = lineage_of
            .get(&(pc_image, *pc))
            .ok_or_else(|| Error::new(format!("the lineages hold no {pc_image} 0x{pc:08x}, which the reviewed list names")))?;
        let b = lineage_of
            .get(&(x_build.as_str(), *x))
            .ok_or_else(|| Error::new(format!("the lineages hold no {x_build} 0x{x:08x}, which the reviewed list names")))?;
        if a == b {
            joined.push(format!("pc 0x{pc:08x} and {x_build} 0x{x:08x} are reviewed {verdict} and share lineage {a}"));
        }
    }
    Ok(joined)
}

/// The rows' Xbox builds, in the order the strict file first names them.
pub fn x_builds(rows: &[StrictRow]) -> Vec<String> {
    distinct_x_builds(rows)
}

/// The run's report: what each rule held, what the rules cost on the known matches, the twin similarities
/// of the rows that no item protects, and the joined rows whose gap ends cannot be followed.
pub fn summary_text(acc: &Accepted) -> String {
    let mut t = String::new();
    let held: Vec<String> = [HoldKind::Reviewed, HoldKind::Size, HoldKind::Twin, HoldKind::LeansOn, HoldKind::Sibling]
        .iter()
        .map(|k| format!("{} {}", k.name(), acc.held_count(*k)))
        .collect();
    let pcs_split = acc
        .rows
        .iter()
        .map(|j| j.row.pc)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|pc| {
            let of_pc: Vec<&Judged> = acc.rows.iter().filter(|j| j.row.pc == *pc).collect();
            of_pc.iter().any(|j| j.held.is_some()) && of_pc.iter().any(|j| j.held.is_none())
        })
        .count();
    t.push_str(&format!(
        "rows       {} ({} PC functions), joined {}, held {} ({})\n",
        acc.rows.len(),
        acc.rows.iter().map(|j| j.row.pc).collect::<BTreeSet<_>>().len(),
        acc.joined_count(),
        acc.rows.len() - acc.joined_count(),
        held.join(", ")
    ));
    t.push_str(&format!("split      {pcs_split} PC functions have a row joined and another held\n"));
    let all_pcs: BTreeSet<u32> = acc.rows.iter().map(|j| j.row.pc).collect();
    let held_pcs: BTreeSet<u32> = acc.rows.iter().filter(|j| j.held.is_some()).map(|j| j.row.pc).collect();
    t.push_str(&format!(
        "pc funcs   {} joined, {} held (a held PC function keeps any row reviewed `same` joined)\n",
        all_pcs.len() - held_pcs.len(),
        held_pcs.len()
    ));
    t.push_str(&format!("leans      {} passes of the spread and lean loop (the last one finds nothing)\n", acc.lean_passes));
    let names = ["shape only", "same callees", "at most one call differs (chosen)"];
    for (rule, name) in names.iter().enumerate() {
        let c = acc.twin_by_rule[rule];
        t.push_str(&format!("twins      {name}: {} rows held directly by twin, {} PC functions\n", c.rows, c.pcs));
    }
    let k_rules = acc.known.held_twin_by_rule;
    t.push_str(&format!(
        "known twins by rule: shape only {}, same callees {}, at most one call {}\n",
        k_rules[0], k_rules[1], k_rules[2]
    ));
    t.push_str(&format!("forwarder  {} PC functions are forwarders (a thunk into 0x02000000..0x03000000)\n", acc.forwarder_pcs()));
    let k = &acc.known;
    t.push_str(&format!(
        "known      {} matches measured: forwarders {}, non-forwarders {} with size ratio inside {SIZE_RATIO_MIN}..={SIZE_RATIO_MAX} {} (inside 0.3..=1.99: {}), held by size {}, by twin {}, by both {}, by either {}\n",
        k.pairs, k.forwarders, k.pairs - k.forwarders, k.size_inside, k.size_inside_wide, k.held_size, k.held_twin, k.held_both, k.held
    ));
    let mut bins = [0usize; 6];
    for j in acc.rows.iter().filter(|j| !j.measure.shared_items) {
        let v = j.measure.best_similarity();
        let i = [0.5, 0.8, 0.9, 0.95, 0.99].iter().position(|&edge| v < edge).unwrap_or(5);
        bins[i] += 1;
    }
    t.push_str(&format!(
        "twin sim   rows without a unique item, by the best twin cosine: <0.5 {}, 0.5-0.8 {}, 0.8-0.9 {}, 0.9-0.95 {}, 0.95-0.99 {}, >=0.99 {}\n",
        bins[0], bins[1], bins[2], bins[3], bins[4], bins[5]
    ));
    let unfollowed = acc.unfollowed();
    t.push_str(&format!("unfollowed joined rows of round >= 2 with an order or shape witness: {}\n", unfollowed.len()));
    for j in unfollowed {
        t.push_str(&format!("  pc 0x{:08x} {} 0x{:08x} round {} {} ({})\n", j.row.pc, j.row.x_build, j.row.x, j.row.round, j.row.split, j.row.run));
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::propose::offsets::count;
    use crate::propose::shape::Shape;

    /// A function with a decompiled text of its own: its offsets are what the shape reads.
    fn fun(va: u32, size: u32, decomp: &str) -> Function {
        Function {
            va,
            name: format!("FUN_{va:08x}"),
            callees: vec![],
            call_sites: vec![],
            callers: vec![],
            complete: true,
            strings: BTreeSet::new(),
            constants: BTreeSet::new(),
            counts: count(decomp),
            unread: None,
            shape: Shape::default(),
            size,
            thunk_target: None,
        }
    }

    /// Body `k`: one offset, unlike every other body, so no two bodies are twins.
    fn body(k: u32) -> String {
        format!("\nvoid FUN_00401000(int *p)\n\n{{\n  p[{k}] = 1;\n  return;\n}}\n")
    }

    fn with_items(mut f: Function, strings: &[&str]) -> Function {
        f.strings = strings.iter().map(|s| s.to_string()).collect();
        f
    }

    fn pair(pc: Vec<Function>, x: Vec<Function>) -> BuildPair {
        pair_named("x360-retail", pc, x)
    }

    fn pair_named(x_name: &str, pc: Vec<Function>, x: Vec<Function>) -> BuildPair {
        let (mut pc, mut x) = (pc, x);
        shape::attach(Source::Typed, &mut [&mut pc, &mut x]);
        BuildPair { pc: Build::new("pc-v10", pc), x: Build::new(x_name, x) }
    }

    /// A function that calls `calls` directly: its callee set and its call sites, as the export gives them.
    fn with_calls(mut f: Function, calls: &[u32]) -> Function {
        let mut sites = calls.to_vec();
        sites.sort_unstable();
        f.callees = sites.iter().copied().collect::<BTreeSet<u32>>().into_iter().collect();
        f.call_sites = sites;
        f
    }

    fn row_in(x_build: &str, pc: u32, x: u32, supports: &str) -> StrictRow {
        StrictRow { x_build: x_build.into(), ..row(pc, x, supports) }
    }

    /// Run [`accept`] on builds handed out by Xbox build name, each once.
    fn run_builds(rows: Vec<StrictRow>, pairs: Vec<(&str, BuildPair)>, reviewed: &BTreeMap<RowKey, Reviewed>) -> Result<Accepted, Error> {
        let mut by_name: HashMap<String, BuildPair> = pairs.into_iter().map(|(n, p)| (n.to_string(), p)).collect();
        accept(rows, "pc-v10", reviewed, &[], |x| by_name.remove(x).ok_or_else(|| Error::new(format!("no build {x}"))))
    }

    fn row(pc: u32, x: u32, supports: &str) -> StrictRow {
        StrictRow {
            pc,
            x_build: "x360-retail".into(),
            x,
            run: "proposals4/pc-v10__x360-retail".into(),
            round: 1,
            split: "two items".into(),
            supports: supports.into(),
            witnesses: parse_witnesses(supports).unwrap(),
        }
    }

    fn reviewed(pc: u32, x: u32, verdict: Verdict, reason: &str) -> (RowKey, Reviewed) {
        ((pc, "x360-retail".to_string(), x), Reviewed { verdict, how_known: "read".into(), reason: reason.into() })
    }

    /// Run [`accept`] on one pair, which the loader hands out once.
    fn run_one(rows: Vec<StrictRow>, p: BuildPair, reviewed: &BTreeMap<RowKey, Reviewed>) -> Accepted {
        let mut once = Some(p);
        accept(rows, "pc-v10", reviewed, &[], |_| once.take().ok_or_else(|| Error::new("loaded twice"))).unwrap()
    }

    const ITEMS: &str = "string:\"shared text\" ; constant:0x00012345";

    #[test]
    fn a_folded_pair_whose_sizes_differ_past_the_rule_is_held_for_size() {
        // The PC function is 65 bytes; the Xbox function holds it among 1,640 bytes of its own.
        let p = pair(vec![fun(1, 65, &body(1))], vec![fun(10, 1640, &body(2))]);
        let acc = run_one(vec![row(1, 10, ITEMS)], p, &BTreeMap::new());
        let h = acc.rows[0].held.clone().expect("held");
        assert_eq!(h.kind, HoldKind::Size, "{h:?}");
    }

    #[test]
    fn a_forwarder_is_no_size_hold_but_a_thunk_outside_the_protection_is() {
        let mut fwd = fun(1, 5, &body(1));
        fwd.thunk_target = Some(0x024e_9be0);
        let mut plain = fun(2, 5, &body(3));
        plain.thunk_target = Some(0x0040_1000);
        let p = pair(vec![fwd, plain], vec![fun(10, 100, &body(2)), fun(20, 100, &body(4))]);
        let acc = run_one(vec![row(1, 10, ITEMS), row(2, 20, ITEMS)], p, &BTreeMap::new());
        assert_eq!(acc.rows[0].held, None, "the forwarder joins");
        assert_eq!(acc.rows[1].held.as_ref().map(|h| h.kind), Some(HoldKind::Size), "a thunk outside the protection is no forwarder");
    }

    #[test]
    fn a_twin_with_no_item_of_its_own_is_held_and_one_with_an_item_joins() {
        // Xbox functions 10 and 11 hold the same body, both 100 bytes, 0x100 apart.
        let twins = || vec![fun(10, 100, &body(2)), fun(11, 100, &body(2))];
        let bare = pair(vec![fun(1, 100, &body(1))], twins());
        let acc = run_one(vec![row(1, 10, "call:caller 0x00000005 -> 0x00000006 [0x00000005->0x00000006] ; call:callee 0x00000007 -> 0x00000008 [0x00000007->0x00000008]")], bare, &BTreeMap::new());
        assert_eq!(acc.rows[0].held.as_ref().map(|h| h.kind), Some(HoldKind::Twin), "{:?}", acc.rows[0]);

        // Both sides hold the same string, and only them: it is a unique item of the pair.
        let with_item = pair(vec![with_items(fun(1, 100, &body(1)), &["shared text"])], vec![with_items(fun(10, 100, &body(2)), &["shared text"]), fun(11, 100, &body(2))]);
        let acc = run_one(vec![row(1, 10, ITEMS)], with_item, &BTreeMap::new());
        assert_eq!(acc.rows[0].held, None, "an item of its own is no twin hold");
    }

    #[test]
    fn a_look_alike_that_calls_other_functions_is_no_twin() {
        // Xbox 10 and 11 have the same offsets and sizes, but two of their calls differ: not twins.
        let a = with_calls(fun(10, 100, &body(2)), &[0x5000, 0x5001]);
        let b = with_calls(fun(11, 100, &body(2)), &[0x6000, 0x6001]);
        let p = pair(vec![fun(1, 100, &body(1))], vec![a, b]);
        let acc = run_one(vec![row(1, 10, ITEMS)], p, &BTreeMap::new());
        assert_eq!(acc.rows[0].held, None, "the same shape with other calls is no twin");
    }

    #[test]
    fn a_twin_outside_the_window_is_no_twin() {
        let far = pair(vec![fun(1, 100, &body(1))], vec![fun(10, 100, &body(2)), fun(10 + TWIN_WINDOW + 0x10, 100, &body(2))]);
        let acc = run_one(vec![row(1, 10, ITEMS)], far, &BTreeMap::new());
        assert_eq!(acc.rows[0].held, None, "the twin lies beyond 0x20000 bytes");
    }

    #[test]
    fn a_refused_and_an_open_row_are_held_whatever_the_rules_say() {
        let ok = || pair(vec![with_items(fun(1, 100, &body(1)), &["shared text"])], vec![with_items(fun(10, 100, &body(2)), &["shared text"])]);
        let refused: BTreeMap<RowKey, Reviewed> = [reviewed(1, 10, Verdict::Refused, "slot is no function")].into_iter().collect();
        let acc = run_one(vec![row(1, 10, ITEMS)], ok(), &refused);
        let h = acc.rows[0].held.clone().expect("held");
        assert_eq!((h.kind, h.reason.as_str()), (HoldKind::Reviewed, "reviewed refused: slot is no function"));
        let open: BTreeMap<RowKey, Reviewed> = [reviewed(1, 10, Verdict::Open, "undecided")].into_iter().collect();
        let acc = run_one(vec![row(1, 10, ITEMS)], ok(), &open);
        assert_eq!(acc.rows[0].held.as_ref().map(|h| h.reason.as_str()), Some("reviewed open: undecided"));
    }

    #[test]
    fn a_same_row_is_let_past_the_size_and_twin_rules_for_its_build() {
        let p = pair(vec![fun(1, 65, &body(1))], vec![fun(10, 1640, &body(2))]);
        let same: BTreeMap<RowKey, Reviewed> = [reviewed(1, 10, Verdict::Same, "same body")].into_iter().collect();
        let acc = run_one(vec![row(1, 10, ITEMS)], p, &same);
        assert_eq!(acc.rows[0].held, None, "same lets the folded pair past the size rule");
    }

    #[test]
    fn a_reviewed_row_that_is_no_row_of_the_strict_file_is_an_error_that_names_it() {
        let stale: BTreeMap<RowKey, Reviewed> = [reviewed(1, 99, Verdict::Refused, "gone")].into_iter().collect();
        let err = accept(vec![row(1, 10, ITEMS)], "pc-v10", &stale, &[], |_| Err(Error::new("not loaded")))
            .unwrap_err()
            .to_string();
        assert!(err.contains("pc 0x00000001 -> x360-retail 0x00000063"), "{err}");
    }

    #[test]
    fn a_row_that_leans_on_a_held_row_chain_of_three_is_held_end_to_end() {
        // A is held for size. B's only call goes through A, so B is left with one witness and leans on A.
        // C's only call goes through B. D's calls go through a pair no row holds, so D joins.
        let pc = vec![fun(1, 65, &body(1)), fun(2, 100, &body(5)), fun(3, 100, &body(6)), fun(4, 100, &body(7))];
        let x = vec![fun(10, 1640, &body(2)), fun(20, 100, &body(3)), fun(30, 100, &body(4)), fun(40, 100, &body(8))];
        let p = pair(pc, x);
        let rows = vec![
            row(3, 30, "call:callee 0x00000002 -> 0x00000014 [0x00000002->0x00000014] ; constant:0x00012345"),
            row(2, 20, "call:caller 0x00000001 -> 0x0000000a [0x00000001->0x0000000a] ; string:\"b\""),
            row(1, 10, ITEMS),
            row(4, 40, "call:callee 0x00000009 -> 0x00000019 [0x00000009->0x00000019] ; constant:0x00012345 ; string:\"d\""),
        ];
        let acc = run_one(rows, p, &BTreeMap::new());
        let by_pc = |pc: u32| acc.rows.iter().find(|j| j.row.pc == pc).unwrap();
        assert_eq!(by_pc(1).held.as_ref().map(|h| h.kind), Some(HoldKind::Size));
        let b = by_pc(2).held.clone().expect("B is held");
        assert_eq!(b.kind, HoldKind::LeansOn);
        assert!(b.reason.contains("pc-v10:0x00000001"), "{b:?}");
        let c = by_pc(3).held.clone().expect("C is held");
        assert_eq!(c.kind, HoldKind::LeansOn);
        assert!(c.reason.contains("pc-v10:0x00000002"), "C names B, not A: {c:?}");
        assert_eq!(by_pc(4).held, None, "D keeps two witnesses");
        assert!(acc.lean_passes >= 3, "the chain takes a pass per link and one that finds nothing: {}", acc.lean_passes);
    }

    #[test]
    fn a_same_row_is_never_held_for_leaning() {
        let p = pair(vec![fun(1, 65, &body(1)), fun(2, 100, &body(5))], vec![fun(10, 1640, &body(2)), fun(20, 100, &body(3))]);
        let rs: BTreeMap<RowKey, Reviewed> = [reviewed(2, 20, Verdict::Same, "same")].into_iter().collect();
        let rows = vec![row(1, 10, ITEMS), row(2, 20, "call:caller 0x00000001 -> 0x0000000a [0x00000001->0x0000000a] ; constant:0x00012345")];
        let acc = run_one(rows, p, &rs);
        assert_eq!(acc.rows[1].held, None, "the reviewed same stays, whatever it leaned on");
    }

    #[test]
    fn a_joined_pair_that_contradicts_is_reported_as_a_contradiction_with_joined_by_proposed() {
        use crate::lineages::{join, Build as LinBuild};
        use crate::matcher::Evidence;
        use crate::images::Platform;
        use crate::xmap::MatchesDir;
        let builds = [
            LinBuild { image_id: "pc-v10".into(), platform: Platform::Pc, functions: vec![1, 2, 3] },
            LinBuild { image_id: "x360-retail".into(), platform: Platform::X360, functions: vec![11, 12, 13] },
        ];
        // PC 1 and PC 2 both join Xbox 11: a contradiction. PC 3 joins Xbox 13 alone.
        let joined = parse_joined(
            &format!("{JOINED_HEADER}\npc-v10\t0x00000001\tx360-retail\t0x0000000b\tproposed\tconstant:0x1\npc-v10\t0x00000002\tx360-retail\t0x0000000b\tproposed\tconstant:0x2\npc-v10\t0x00000003\tx360-retail\t0x0000000d\tproposed\tconstant:0x3\n"),
            "t",
        )
        .unwrap();
        let dir = MatchesDir { pairs: proposed_matches(&joined), conflicts_files: 0 };
        let l = join(&builds, &dir).unwrap();
        assert_eq!(l.contradictions.len(), 1, "two PC functions reach 0x0b");
        let contradicted = l.rows.iter().find(|r| r.image_id == "x360-retail" && r.va == 11).unwrap();
        assert_eq!(contradicted.joined_by, "-", "the functions of a contradiction stay apart");
        let joined_row = l.rows.iter().find(|r| r.image_id == "x360-retail" && r.va == 13).unwrap();
        assert_eq!(joined_row.joined_by, "proposed", "a joined pair carries the proposed evidence");
        assert_eq!(Evidence::Proposed.as_str(), "proposed");
        assert!(Evidence::parse("proposed").is_none(), "a match file never carries proposed");
    }

    #[test]
    fn the_strict_file_is_read_with_its_witnesses_and_refused_when_malformed() {
        let ok = format!("{STRICT_HEADER}\n");
        assert!(parse_strict(&ok, "t").unwrap().is_empty());
        let good = format!("{STRICT_HEADER}\n0x00000001\tx360-retail\t0x0000000a\tproposals4/pc-v10__x360-retail\t1\ttwo items\tstring:\"a ; b\" ; constant:0x00012345\n");
        let rows = parse_strict(&good, "t").unwrap();
        assert_eq!(rows[0].witnesses, vec![Witness::Item, Witness::Item], "a separator inside quotes is part of the string");
        let one = format!("{STRICT_HEADER}\n0x00000001\tx360-retail\t0x0000000a\tproposals4/pc-v10__x360-retail\t1\ttwo items\tconstant:0x1\n");
        assert!(parse_strict(&one, "t").unwrap_err().to_string().contains("witnesses"));
        let no_pair = format!("{STRICT_HEADER}\n0x00000001\tx360-retail\t0x0000000a\trun\t1\tx\tcall:caller 0x1 -> 0x2 ; constant:0x1\n");
        assert!(parse_strict(&no_pair, "t").unwrap_err().to_string().contains("names no known pair"));
        let twice = format!("{good}0x00000001\tx360-retail\t0x0000000b\trun\t1\tx\tconstant:0x1 ; constant:0x2\n");
        assert!(parse_strict(&twice, "t").unwrap_err().to_string().contains("second row"));
        assert!(parse_strict("a\tb\n", "t").is_err());
    }

    #[test]
    fn the_reviewed_list_is_read_strictly() {
        let ok = format!("{REVIEWED_HEADER}\n0x00408ad0\tx360-retail\t0x82159220\tsame\tread in full\treason\n");
        assert_eq!(parse_reviewed(&ok, "t").unwrap().len(), 1);
        let bad_verdict = format!("{REVIEWED_HEADER}\n0x00408ad0\tx360-retail\t0x82159220\tmaybe\tread\treason\n");
        assert!(parse_reviewed(&bad_verdict, "t").unwrap_err().to_string().contains("maybe"));
        let dup = format!("{ok}0x00408ad0\tx360-retail\t0x82159220\tsame\tread\treason\n");
        assert!(parse_reviewed(&dup, "t").unwrap_err().to_string().contains("listed twice"));
        let no_reason = format!("{REVIEWED_HEADER}\n0x00408ad0\tx360-retail\t0x82159220\tsame\tread\t \n");
        assert!(parse_reviewed(&no_reason, "t").unwrap_err().to_string().contains("must not be empty"));
    }

    #[test]
    fn a_joined_file_must_carry_the_proposed_evidence() {
        let text = format!("{JOINED_HEADER}\npc-v10\t0x00000001\tx360-retail\t0x0000000b\tbytes\tx\n");
        assert!(parse_joined(&text, "t").unwrap_err().to_string().contains("not \"proposed\""));
    }

    #[test]
    fn a_held_row_holds_the_other_builds_of_its_pc_function() {
        // Retail: PC 1 is 65 bytes against a 1,640-byte Xbox function, a size hold. Preview-final: PC 1 would join.
        let retail = pair_named("x360-retail", vec![fun(1, 65, &body(1))], vec![fun(10, 1640, &body(2))]);
        let final_ = pair_named("x360-preview-final", vec![with_items(fun(1, 100, &body(1)), &["shared text"])], vec![with_items(fun(20, 100, &body(3)), &["shared text"])]);
        let rows = vec![row_in("x360-retail", 1, 10, ITEMS), row_in("x360-preview-final", 1, 20, ITEMS)];
        let acc = run_builds(rows, vec![("x360-retail", retail), ("x360-preview-final", final_)], &BTreeMap::new()).unwrap();
        assert_eq!(acc.rows[0].held.as_ref().map(|h| h.kind), Some(HoldKind::Size));
        let sibling = acc.rows[1].held.clone().expect("the other build of the PC function is held");
        assert_eq!(sibling.kind, HoldKind::Sibling, "{sibling:?}");
        assert!(sibling.reason.contains("x360-retail 0x0000000a"), "the reason names the row it comes from: {sibling:?}");
    }

    #[test]
    fn a_same_row_joins_by_itself_and_no_sibling_hold_reaches_it() {
        // Both builds of PC 1 are 65 bytes against 1,640: retail is reviewed `same`, so only preview-final holds.
        let retail = pair_named("x360-retail", vec![fun(1, 65, &body(1))], vec![fun(10, 1640, &body(2))]);
        let final_ = pair_named("x360-preview-final", vec![fun(1, 65, &body(1))], vec![fun(20, 1640, &body(3))]);
        let rows = vec![row_in("x360-retail", 1, 10, ITEMS), row_in("x360-preview-final", 1, 20, ITEMS)];
        let same: BTreeMap<RowKey, Reviewed> = [(( 1, "x360-retail".to_string(), 10), Reviewed { verdict: Verdict::Same, how_known: "read".into(), reason: "same".into() })].into_iter().collect();
        let acc = run_builds(rows, vec![("x360-retail", retail), ("x360-preview-final", final_)], &same).unwrap();
        assert_eq!(acc.rows[0].held, None, "the same row joins by itself");
        assert_eq!(acc.rows[1].held.as_ref().map(|h| h.kind), Some(HoldKind::Size), "the other build holds by its own size");
    }

    #[test]
    fn a_same_row_and_a_refused_sibling_of_one_pc_function_are_an_error_naming_both() {
        let retail = pair_named("x360-retail", vec![fun(1, 100, &body(1))], vec![fun(10, 100, &body(2))]);
        let final_ = pair_named("x360-preview-final", vec![fun(1, 100, &body(1))], vec![fun(20, 100, &body(3))]);
        let rows = vec![row_in("x360-retail", 1, 10, ITEMS), row_in("x360-preview-final", 1, 20, ITEMS)];
        let reviewed: BTreeMap<RowKey, Reviewed> = [
            ((1, "x360-retail".to_string(), 10), Reviewed { verdict: Verdict::Same, how_known: "read".into(), reason: "same".into() }),
            ((1, "x360-preview-final".to_string(), 20), Reviewed { verdict: Verdict::Refused, how_known: "read".into(), reason: "wrong".into() }),
        ]
        .into_iter()
        .collect();
        let err = run_builds(rows, vec![("x360-retail", retail), ("x360-preview-final", final_)], &reviewed).unwrap_err().to_string();
        assert!(err.contains("0x00000001") && err.contains("x360-retail 0x0000000a") && err.contains("x360-preview-final 0x00000014"), "{err}");
    }

    #[test]
    fn the_leans_rule_runs_on_pc_functions_held_by_a_sibling_row() {
        // Retail: PC 2 is held for size, and PC 1's retail row leans on PC 2's call, so PC 1 is held.
        // Preview-final: PC 1's row there joins alone, but it is held by its sibling; PC 3 calls through it.
        let retail = pair_named(
            "x360-retail",
            vec![fun(1, 100, &body(1)), fun(2, 65, &body(4))],
            vec![fun(10, 100, &body(2)), fun(20, 1640, &body(5))],
        );
        let final_ = pair_named(
            "x360-preview-final",
            vec![fun(1, 100, &body(1)), fun(3, 100, &body(6))],
            vec![fun(30, 100, &body(3)), fun(40, 100, &body(7))],
        );
        let rows = vec![
            row_in("x360-retail", 2, 20, ITEMS),
            row_in("x360-retail", 1, 10, "call:caller 0x00000002 -> 0x00000014 [0x00000002->0x00000014] ; string:\"a\""),
            row_in("x360-preview-final", 1, 30, ITEMS),
            row_in("x360-preview-final", 3, 40, "call:caller 0x00000001 -> 0x0000001e [0x00000001->0x0000001e] ; constant:0x00012345"),
        ];
        let acc = run_builds(rows, vec![("x360-retail", retail), ("x360-preview-final", final_)], &BTreeMap::new()).unwrap();
        assert_eq!(acc.rows[0].held.as_ref().map(|h| h.kind), Some(HoldKind::Size));
        let leaning = acc.rows[1].held.clone().expect("PC 1's retail row leans on PC 2");
        assert_eq!(leaning.kind, HoldKind::LeansOn, "{leaning:?}");
        assert_eq!(acc.rows[2].held.as_ref().map(|h| h.kind), Some(HoldKind::Sibling), "PC 1's preview-final row is held by its sibling");
        let third = acc.rows[3].held.clone().expect("PC 3 leans on the sibling-held row");
        assert_eq!(third.kind, HoldKind::LeansOn, "{third:?}");
        assert!(third.reason.contains("pc-v10:0x00000001"), "{third:?}");
        assert!(acc.lean_passes >= 3, "each spread and each lean that follows it takes a pass: {}", acc.lean_passes);
    }

    #[test]
    fn twins_may_differ_by_one_call_and_not_by_two() {
        // Xbox 10 calls 5 and 6. Xbox 11 has the same shape; PC 1 has no twin, so the Xbox side decides.
        let with_xbox_11 = |calls: &[u32]| {
            pair(
                vec![fun(1, 100, &body(1))],
                vec![with_calls(fun(10, 100, &body(2)), &[5, 6]), with_calls(fun(11, 100, &body(2)), calls)],
            )
        };
        for (calls, twin) in [(&[5, 6][..], true), (&[5, 7][..], true), (&[5, 6, 7][..], true), (&[7, 8][..], false)] {
            let acc = run_one(vec![row(1, 10, ITEMS)], with_xbox_11(calls), &BTreeMap::new());
            let held_as_twin = acc.rows[0].held.as_ref().is_some_and(|h| h.kind == HoldKind::Twin);
            assert_eq!(held_as_twin, twin, "callee 11 calls {calls:?}: {:?}", acc.rows[0].held);
        }
    }

    #[test]
    fn two_call_lists_differ_by_at_most_one_call_on_each_side() {
        assert!(calls_differ_by_at_most_one(&[5, 6], &[5, 6]), "equal lists");
        assert!(calls_differ_by_at_most_one(&[5, 6], &[5, 7]), "one replaced");
        assert!(calls_differ_by_at_most_one(&[5, 6], &[5, 6, 7]), "one added");
        assert!(calls_differ_by_at_most_one(&[5, 5], &[5]), "a callee called twice counts each call");
        assert!(!calls_differ_by_at_most_one(&[5, 6], &[7, 8]), "two replaced");
    }

    #[test]
    fn a_refused_or_open_pair_in_one_lineage_is_reported_and_a_same_pair_is_not_checked() {
        let row = |image: &str, va: u32, lineage: &str| crate::lineages::Row {
            lineage: lineage.into(),
            image_id: image.into(),
            va,
            joined_by: "bytes".into(),
        };
        let rows = vec![
            row("pc-v10", 1, "pc-v10:0x00000001"),
            row("x360-retail", 10, "pc-v10:0x00000001"),
            row("pc-v10", 2, "pc-v10:0x00000002"),
            row("x360-retail", 20, "x360-retail:0x00000014"),
        ];
        let refused: BTreeMap<RowKey, Reviewed> = [
            ((1, "x360-retail".to_string(), 10), Reviewed { verdict: Verdict::Refused, how_known: "read".into(), reason: "wrong".into() }),
            ((2, "x360-retail".to_string(), 20), Reviewed { verdict: Verdict::Open, how_known: "read".into(), reason: "open".into() }),
        ]
        .into_iter()
        .collect();
        let found = refused_joined(&rows, "pc-v10", &refused).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("0x00000001") && found[0].contains("x360-retail 0x0000000a"), "{found:?}");
        let same: BTreeMap<RowKey, Reviewed> = [((1, "x360-retail".to_string(), 10), Reviewed { verdict: Verdict::Same, how_known: "read".into(), reason: "same".into() })].into_iter().collect();
        assert!(refused_joined(&rows, "pc-v10", &same).unwrap().is_empty(), "same rows are not checked");
        let missing: BTreeMap<RowKey, Reviewed> = [((9, "x360-retail".to_string(), 10), Reviewed { verdict: Verdict::Refused, how_known: "read".into(), reason: "x".into() })].into_iter().collect();
        assert!(refused_joined(&rows, "pc-v10", &missing).is_err(), "a reviewed PC function the lineages lack is an error");
    }

    #[test]
    fn the_separator_only_splits_outside_quotes() {
        assert_eq!(split_witnesses("constant:0x1 ; order:gap"), vec!["constant:0x1", "order:gap"]);
        assert_eq!(split_witnesses("string:\"x \\\" ; y\" ; shape:1"), vec!["string:\"x \\\" ; y\"", "shape:1"]);
    }
}
