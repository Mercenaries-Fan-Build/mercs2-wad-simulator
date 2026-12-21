//! Cross-image checks of two `exemap reach` runs, through a `match` output (`<a>__<b>.tsv`).
//!
//! * [`compare_classes`]: for every function pair, the reach class on each side; the pairs whose classes differ
//!   are listed with both chains.
//! * [`pair_seeds`]: the start lists have no translation, so a seed of image `a` is paired by position: the nearest
//!   export function before it (its anchor) is looked up in the match, and the twin is that function's match
//!   plus the same distance. A twin counts when image `b` lists a seed there; its leading bytes tell whether the
//!   code agrees.

use std::collections::{BTreeMap, BTreeSet};

use crate::Error;

fn hex(s: &str) -> Option<u32> {
    u32::from_str_radix(s.strip_prefix("0x")?, 16).ok()
}

/// One function row of a `reach.tsv`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReachRow {
    pub va: u32,
    pub name: String,
    pub class: String,
    pub root: String,
    pub via: String,
    pub block: String,
}

/// The function rows of a `reach.tsv` (the rows of reached addresses with no function are left out).
pub fn parse_reach(text: &str, what: &str) -> Result<Vec<ReachRow>, Error> {
    let mut out = Vec::new();
    for (i, l) in text.lines().enumerate().skip(1) {
        let c: Vec<&str> = l.split('\t').collect();
        if c.len() < 10 {
            return Err(Error::new(format!("{what} line {}: {} cells", i + 1, c.len())));
        }
        if c[1] == "(no function in the export)" {
            continue;
        }
        let va = hex(c[0]).ok_or_else(|| Error::new(format!("{what} line {}: va {:?}", i + 1, c[0])))?;
        out.push(ReachRow { va, name: c[1].to_string(), class: c[2].to_string(), root: c[3].to_string(), via: c[4].to_string(), block: c[9].to_string() });
    }
    Ok(out)
}

/// Two paired functions whose classes differ.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Disagreement {
    pub a: ReachRow,
    pub b: ReachRow,
}

/// The result of [`compare_classes`].
#[derive(Clone, Debug, Default)]
pub struct ClassCmp {
    /// (class in a, class in b) -> pairs.
    pub matrix: BTreeMap<(String, String), usize>,
    pub disagreements: Vec<Disagreement>,
    /// Functions of `a` with no pair, or whose pair is no function row of `b`.
    pub unpaired: usize,
}

/// Compare the classes of the functions the match pairs.
pub fn compare_classes(a: &[ReachRow], b: &[ReachRow], pairs: &BTreeMap<u32, u32>) -> ClassCmp {
    let by_b: BTreeMap<u32, &ReachRow> = b.iter().map(|r| (r.va, r)).collect();
    let mut out = ClassCmp::default();
    for ra in a {
        match pairs.get(&ra.va).and_then(|v| by_b.get(v)) {
            None => out.unpaired += 1,
            Some(rb) => {
                *out.matrix.entry((ra.class.clone(), rb.class.clone())).or_default() += 1;
                if ra.class != rb.class {
                    out.disagreements.push(Disagreement { a: ra.clone(), b: (*rb).clone() });
                }
            }
        }
    }
    out
}

/// One row of a `reach_seeds.tsv`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeedIn {
    pub va: u32,
    pub kind: String,
    pub listed: bool,
    /// The nearest export function before it and the distance.
    pub anchor: Option<(u32, u32)>,
}

/// The rows of a `reach_seeds.tsv`.
pub fn parse_seeds(text: &str, what: &str) -> Result<Vec<SeedIn>, Error> {
    let mut out = Vec::new();
    for (i, l) in text.lines().enumerate().skip(1) {
        let c: Vec<&str> = l.split('\t').collect();
        if c.len() < 8 {
            return Err(Error::new(format!("{what} line {}: {} cells", i + 1, c.len())));
        }
        let va = hex(c[0]).ok_or_else(|| Error::new(format!("{what} line {}: va {:?}", i + 1, c[0])))?;
        // `0x00a74c00 +0xe0 (size 223)` or `-`
        let mut w = c[7].split_whitespace();
        let anchor = w.next().and_then(hex).zip(w.next().and_then(|d| hex(d.trim_start_matches('+'))));
        out.push(SeedIn { va, kind: c[1].to_string(), listed: c[2] == "yes", anchor });
    }
    Ok(out)
}

/// How a seed of one image pairs with the other image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pairing {
    /// The twin is a listed seed of the other image and the leading bytes agree.
    Clean,
    /// The twin is a listed seed of the other image and the leading bytes differ.
    Mismatch,
    /// No twin: `anchor-unpaired` (no anchor, or the anchor has no match), `not-a-seed` (the other image lists no
    /// seed at the twin address) or `unlisted` (it has a candidate there that is not in its list).
    NoTwin(&'static str),
}

/// A seed and its pairing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeedPair {
    pub a: u32,
    pub kind: String,
    pub anchor: Option<(u32, u32)>,
    pub twin: Option<u32>,
    pub pairing: Pairing,
}

/// Pair the listed seeds of `a` with the seeds of `b` through `pairs` (a function of `a` -> its match in `b`).
/// `bytes_a(va)` and `bytes_b(va)` give the leading bytes at an address of each image.
pub fn pair_seeds(a: &[SeedIn], b: &[SeedIn], pairs: &BTreeMap<u32, u32>, bytes_a: &dyn Fn(u32) -> Option<Vec<u8>>, bytes_b: &dyn Fn(u32) -> Option<Vec<u8>>) -> Vec<SeedPair> {
    let listed_b: BTreeSet<u32> = b.iter().filter(|s| s.listed).map(|s| s.va).collect();
    let cand_b: BTreeSet<u32> = b.iter().map(|s| s.va).collect();
    a.iter()
        .filter(|s| s.listed)
        .map(|s| {
            let twin = s.anchor.and_then(|(f, d)| pairs.get(&f).map(|g| g.wrapping_add(d)));
            let pairing = match twin {
                None => Pairing::NoTwin("anchor-unpaired"),
                Some(t) if listed_b.contains(&t) => {
                    let (x, y) = (bytes_a(s.va), bytes_b(t));
                    if x.is_some() && x == y {
                        Pairing::Clean
                    } else {
                        Pairing::Mismatch
                    }
                }
                Some(t) if cand_b.contains(&t) => Pairing::NoTwin("unlisted"),
                Some(_) => Pairing::NoTwin("not-a-seed"),
            };
            SeedPair { a: s.va, kind: s.kind.clone(), anchor: s.anchor, twin, pairing }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(va: u32, class: &str) -> ReachRow {
        ReachRow { va, name: "F".into(), class: class.into(), root: "-".into(), via: "-".into(), block: ".text".into() }
    }

    #[test]
    fn classes_are_compared_along_the_pairs() {
        let a = [row(0x401000, "reached"), row(0x401100, "reached"), row(0x401200, "unreferenced"), row(0x401300, "reached")];
        let b = [row(0x402000, "reached"), row(0x402100, "unreferenced"), row(0x402200, "unreferenced")];
        let pairs: BTreeMap<u32, u32> = [(0x401000, 0x402000), (0x401100, 0x402100), (0x401200, 0x402200)].into();
        let c = compare_classes(&a, &b, &pairs);
        assert_eq!(c.unpaired, 1);
        assert_eq!(c.matrix[&("reached".into(), "reached".into())], 1);
        assert_eq!(c.matrix[&("unreferenced".into(), "unreferenced".into())], 1);
        assert_eq!(c.disagreements.len(), 1);
        assert_eq!((c.disagreements[0].a.va, c.disagreements[0].b.va), (0x401100, 0x402100));
    }

    #[test]
    fn a_seed_is_paired_by_its_anchor_and_distance() {
        let seed = |va, listed, anchor| SeedIn { va, kind: "call".into(), listed, anchor };
        let a = [seed(0x401110, true, Some((0x401100, 0x10))), seed(0x401220, true, Some((0x401200, 0x20))), seed(0x401330, true, Some((0x401300, 0x30))), seed(0x401440, true, None), seed(0x401550, false, Some((0x401500, 0x50)))];
        let b = [seed(0x402110, true, Some((0x402100, 0x10))), seed(0x402220, true, Some((0x402200, 0x20))), seed(0x402330, false, Some((0x402300, 0x30)))];
        let pairs: BTreeMap<u32, u32> = [(0x401100, 0x402100), (0x401200, 0x402200), (0x401300, 0x402300)].into();
        let bytes_a = |va: u32| Some(vec![(va & 0xff) as u8]);
        let bytes_b = |va: u32| Some(vec![if va == 0x402220 { 0xee } else { (va & 0xff) as u8 }]);
        let p = pair_seeds(&a, &b, &pairs, &bytes_a, &bytes_b);
        assert_eq!(p.len(), 4, "only listed seeds are paired");
        assert_eq!(p[0].pairing, Pairing::Clean);
        assert_eq!(p[1].pairing, Pairing::Mismatch);
        assert_eq!(p[2].pairing, Pairing::NoTwin("unlisted"));
        assert_eq!(p[3].pairing, Pairing::NoTwin("anchor-unpaired"));
    }

    #[test]
    fn the_rows_of_a_reach_and_a_seed_file_parse() {
        let r = "va\tname\tclass\troot\tvia\tsystem\tsubsystem\tport\theld_by\tblock\n0x00401000\tF\treached\tentry\troot\ta\tb\tnone\t-\t.text\n0x00401010\t(no function in the export)\treached\tentry\tcall\ta\tb\tnone\t-\t-\n";
        assert_eq!(parse_reach(r, "r").unwrap().len(), 1);
        let s = "va\tkind\tin_list\tnot_listed\tvia\tpreceded_by\tends_in\tnearest_export_before\tinside_export_function\n0x00a74ce0\tcall\tyes\t-\tcall 0x1 @0x2\tint3\tret\t0x00a74c00 +0xe0 (size 223)\t-\n";
        let p = parse_seeds(s, "s").unwrap();
        assert_eq!(p[0].anchor, Some((0xa74c00, 0xe0)));
        assert!(p[0].listed);
    }
}
