//! Lineages: the functions that the accepted pairs of every `exemap match` output join, over all
//! builds of the match graph.
//!
//! **Input.** One functions export per build (`<image_id>.functions.jsonl`, read by
//! [`crate::annotate::read_functions`]) and the matches directory ([`crate::xmap::load_dir`]). Pairs that
//! `propose-accept` joined come in as extra pairs with the evidence `proposed` ([`crate::accept`]), so a
//! `joined_by` word says which pairs the matcher did not accept.
//! A functions file of an image `images.tsv` does not list is an error, and so is a pairs file
//! whose image has no functions file, or a pair that names an address that is no function of its
//! export. Other files of the functions directory (annotations, logs) are not read.
//!
//! **Lineage.** The connected components of the pairs: every function a chain of accepted pairs
//! joins, across the builds. A function no pair names is a lineage of one. Each function is in
//! exactly one lineage. A lineage is named by its smallest member, `image_id:0x%08x`, in
//! `images.tsv` order then address (the same first-in-order rule as [`crate::hashjoin`]'s labels),
//! so the same input always gives the same names. Components are found with union-find, which
//! follows no recursion.
//!
//! **Contradiction.** A lineage holding two functions of one build is not one function: it is
//! reported with the pairs that joined it, and each of its functions becomes a lineage of one. The
//! pairs are not split or chosen between.
//!
//! **Output.** The lineages TSV (header [`LINEAGES_HEADER`]) has one row per function, in build
//! order then address. `joined_by` is the sorted, distinct evidence words of the accepted pairs
//! that name the function, `-` when none does and for every function of a contradicted lineage.
//! The contradictions TSV (header [`CONTRADICTIONS_HEADER`]) has one row per contradicted lineage.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use crate::annotate::read_functions;
use crate::images::{Images, Platform};
use crate::matcher::Evidence;
use crate::xmap::{parse_address, MatchesDir};
use crate::Error;

/// The header of the lineages TSV.
pub const LINEAGES_HEADER: &str = "lineage\timage_id\tfunction\tjoined_by";

/// The header of the contradictions TSV.
pub const CONTRADICTIONS_HEADER: &str = "lineage\tfunctions\tpairs";

/// One build's functions: its image, its platform and its function addresses, ascending.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build {
    pub image_id: String,
    pub platform: Platform,
    pub functions: Vec<u32>,
}

/// One function row of the lineages TSV.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub lineage: String,
    pub image_id: String,
    pub va: u32,
    pub joined_by: String,
}

/// One lineage that holds two functions of one build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contradiction {
    pub lineage: String,
    /// Every function of the lineage, `image_id:0x%08x`, in node order.
    pub functions: Vec<String>,
    /// Every accepted pair inside the lineage: `a -> b (evidence)`, in input order.
    pub pairs: Vec<String>,
}

/// The lineages of every build, with the counts the report prints.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lineages {
    pub rows: Vec<Row>,
    pub contradictions: Vec<Contradiction>,
    /// Lineages (contradicted functions count as lineages of one) by the platforms they cover.
    pub by_platforms: BTreeMap<String, usize>,
    /// Per build, in build order: its functions, and those in a lineage with another platform.
    pub per_build: Vec<BuildCount>,
    /// Pairs of the refused list that were left out of the join.
    pub refused_pairs: usize,
}

/// One build's line of the report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildCount {
    pub image_id: String,
    pub functions: usize,
    pub with_other_platform: usize,
}

/// One accepted pair between two nodes, with its evidence.
struct Edge {
    a: usize,
    b: usize,
    evidence: Vec<Evidence>,
}

/// Union-find over node ids. `find` walks the parent links in a loop and halves the path as it
/// goes; `union` always keeps the smaller root, so a root is its component's smallest node.
struct Forest {
    parent: Vec<usize>,
}

impl Forest {
    fn new(n: usize) -> Forest {
        Forest { parent: (0..n).collect() }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            self.parent[ra.max(rb)] = ra.min(rb);
        }
    }
}

/// The header of the refused-pairs list read by [`parse_refusals`].
pub const REFUSALS_HEADER: &str = "image_a\tfunction_a\timage_b\tfunction_b\tevidence\treason";

/// One accepted pair named by its builds and addresses, in the orientation of its pairs file.
pub type PairKey = (String, u32, String, u32);

/// Parse a reviewed list of pairs to refuse (header [`REFUSALS_HEADER`]). Fails on a malformed row,
/// a row whose reason is empty, and a pair listed twice.
pub fn parse_refusals(text: &str, what: &str) -> Result<BTreeSet<PairKey>, Error> {
    let mut lines = text.lines();
    let header = lines.next().ok_or_else(|| Error::new(format!("{what}: empty")))?;
    if header != REFUSALS_HEADER {
        return Err(Error::new(format!("{what}: header {header:?} is not {REFUSALS_HEADER:?}")));
    }
    let mut refused = BTreeSet::new();
    for (i, line) in lines.enumerate() {
        let n = i + 2;
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() != 6 {
            return Err(Error::new(format!("{what} line {n}: {} fields, expected 6", f.len())));
        }
        if f[5].trim().is_empty() {
            return Err(Error::new(format!("{what} line {n}: no reason")));
        }
        let a = parse_address(f[1]).map_err(|e| Error::new(format!("{what} line {n}: {e}")))?;
        let b = parse_address(f[3]).map_err(|e| Error::new(format!("{what} line {n}: {e}")))?;
        if !refused.insert((f[0].to_string(), a, f[2].to_string(), b)) {
            return Err(Error::new(format!("{what} line {n}: the pair is listed twice")));
        }
    }
    Ok(refused)
}

/// Join the builds' functions by the accepted pairs, with no refusals. `builds` must be in
/// `images.tsv` order. Any pair naming no function of its export fails the join.
pub fn join(builds: &[Build], matches: &MatchesDir) -> Result<Lineages, Error> {
    join_refusing(builds, matches, &BTreeSet::new())
}

/// [`join`], leaving out the pairs of `refused`. A pair that names an address no function of its
/// export has is refused only when `refused` lists it; a listed pair whose two functions exist, or
/// that no pair file holds, is an error too.
pub fn join_refusing(builds: &[Build], matches: &MatchesDir, refused: &BTreeSet<PairKey>) -> Result<Lineages, Error> {
    // Node ids ascend in (build, address) order, so the smallest node of a component is its name.
    let mut nodes: Vec<(usize, u32)> = Vec::new();
    let mut node_of: HashMap<(usize, u32), usize> = HashMap::new();
    for (bi, b) in builds.iter().enumerate() {
        for &va in &b.functions {
            node_of.insert((bi, va), nodes.len());
            nodes.push((bi, va));
        }
    }
    let build_of: HashMap<&str, usize> = builds.iter().enumerate().map(|(i, b)| (b.image_id.as_str(), i)).collect();
    let name = |n: usize| format!("{}:0x{:08x}", builds[nodes[n].0].image_id, nodes[n].1);

    let mut forest = Forest::new(nodes.len());
    let mut edges: Vec<Edge> = Vec::new();
    // A pair naming no function of its export is either refused (listed) or fails the join; every
    // such pair is listed, and nothing is written until the list is complete.
    let mut not_functions: Vec<String> = Vec::new();
    let mut used_refusals: BTreeSet<PairKey> = BTreeSet::new();
    let mut refused_pairs = 0;
    let mut stale: Vec<String> = Vec::new();
    for p in &matches.pairs {
        let build_index = |id: &str| {
            build_of
                .get(id)
                .copied()
                .ok_or_else(|| Error::new(format!("a pairs file names image {id}, which has no functions export")))
        };
        let (ba, bb) = (build_index(&p.image_a)?, build_index(&p.image_b)?);
        for (&(a, b), evidence) in p.pairs.iter().zip(&p.evidence) {
            let key: PairKey = (p.image_a.clone(), a, p.image_b.clone(), b);
            let named = |build: usize, va: u32| node_of.get(&(build, va)).copied();
            match (named(ba, a), named(bb, b)) {
                (Some(na), Some(nb)) => {
                    if refused.contains(&key) {
                        stale.push(describe(&key));
                    }
                    forest.union(na, nb);
                    edges.push(Edge { a: na, b: nb, evidence: evidence.clone() });
                }
                _ if refused.contains(&key) => {
                    refused_pairs += 1;
                    used_refusals.insert(key);
                }
                _ => not_functions.push(format!("{} ({})", describe(&key), join_words(evidence))),
            }
        }
    }
    if !not_functions.is_empty() {
        return Err(Error::new(format!(
            "{} pairs name an address that is no function of its build's export, and the refused list does not hold them:\n  {}",
            not_functions.len(),
            not_functions.join("\n  ")
        )));
    }
    if !stale.is_empty() {
        return Err(Error::new(format!("the refused list holds pairs whose two functions exist:\n  {}", stale.join("\n  "))));
    }
    let unused: Vec<String> = refused.difference(&used_refusals).map(describe).collect();
    if !unused.is_empty() {
        return Err(Error::new(format!("the refused list holds pairs no matches file holds:\n  {}", unused.join("\n  "))));
    }

    let mut members: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for n in 0..nodes.len() {
        let root = forest.find(n);
        members.entry(root).or_default().push(n);
    }
    let mut contradicted = vec![false; nodes.len()];
    let mut contradictions = Vec::new();
    for (&root, ns) in &members {
        let mut builds_seen = BTreeSet::new();
        if ns.iter().all(|&n| builds_seen.insert(nodes[n].0)) {
            continue;
        }
        for &n in ns {
            contradicted[n] = true;
        }
        let inside: Vec<String> = edges
            .iter()
            .filter(|e| forest.find(e.a) == root)
            .map(|e| format!("{} -> {} ({})", name(e.a), name(e.b), join_words(&e.evidence)))
            .collect();
        contradictions.push(Contradiction {
            lineage: name(ns[0]),
            functions: ns.iter().map(|&n| name(n)).collect(),
            pairs: inside,
        });
    }

    // Each node's evidence words, over its accepted pairs; a contradicted node holds none.
    let mut words: Vec<BTreeSet<&'static str>> = vec![BTreeSet::new(); nodes.len()];
    for e in &edges {
        for w in &e.evidence {
            words[e.a].insert(w.as_str());
            words[e.b].insert(w.as_str());
        }
    }
    let mut rows = Vec::with_capacity(nodes.len());
    let mut component_name: HashMap<usize, String> = HashMap::new();
    for (&root, ns) in &members {
        component_name.insert(root, name(ns[0]));
    }
    for n in 0..nodes.len() {
        let root = forest.find(n);
        let (lineage, joined_by) = if contradicted[n] {
            (name(n), "-".to_string())
        } else if words[n].is_empty() {
            (component_name[&root].clone(), "-".to_string())
        } else {
            (component_name[&root].clone(), words[n].iter().copied().collect::<Vec<_>>().join(","))
        };
        rows.push(Row { lineage, image_id: builds[nodes[n].0].image_id.clone(), va: nodes[n].1, joined_by });
    }

    let (by_platforms, per_build) = report(builds, &nodes, &members, &contradicted);
    Ok(Lineages { rows, contradictions, by_platforms, per_build, refused_pairs })
}

fn describe(key: &PairKey) -> String {
    format!("{} 0x{:08x} -> {} 0x{:08x}", key.0, key.1, key.2, key.3)
}

/// The platform sets of the lineages, and each build's functions that share a lineage with another
/// platform. A contradicted function is a lineage of one.
fn report(
    builds: &[Build],
    nodes: &[(usize, u32)],
    members: &BTreeMap<usize, Vec<usize>>,
    contradicted: &[bool],
) -> (BTreeMap<String, usize>, Vec<BuildCount>) {
    let mut by_platforms: BTreeMap<String, usize> = BTreeMap::new();
    let mut per_build: Vec<BuildCount> =
        builds.iter().map(|b| BuildCount { image_id: b.image_id.clone(), functions: b.functions.len(), with_other_platform: 0 }).collect();
    let mut count = |ns: &[usize]| {
        let platforms: BTreeSet<Platform> = ns.iter().map(|&n| builds[nodes[n].0].platform).collect();
        let name = platforms.iter().map(|p| p.as_str()).collect::<Vec<_>>().join("+");
        *by_platforms.entry(name).or_insert(0) += 1;
        if platforms.len() > 1 {
            for &n in ns {
                per_build[nodes[n].0].with_other_platform += 1;
            }
        }
    };
    for ns in members.values() {
        if ns.iter().any(|&n| contradicted[n]) {
            for &n in ns {
                count(&[n]);
            }
        } else {
            count(ns);
        }
    }
    (by_platforms, per_build)
}

fn join_words(words: &[Evidence]) -> String {
    words.iter().map(|w| w.as_str()).collect::<Vec<_>>().join(",")
}

/// Read every functions export of `dir` (`<image_id>.functions.jsonl`), checked against `images`:
/// the image must be listed, the export must name it and carry its sha256. Files of other names
/// are not read. Returns the builds in `images.tsv` order.
pub fn read_builds(dir: &Path, images: &Images) -> Result<Vec<Build>, Error> {
    const SUFFIX: &str = ".functions.jsonl";
    let entries = std::fs::read_dir(dir).map_err(|e| Error::new(format!("read {}: {e}", dir.display())))?;
    let mut found: BTreeMap<String, std::path::PathBuf> = BTreeMap::new();
    for entry in entries {
        let path = entry.map_err(|e| Error::new(format!("read {}: {e}", dir.display())))?.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        let Some(id) = name.strip_suffix(SUFFIX) else { continue };
        if images.image(id).is_none() {
            return Err(Error::new(format!("{}: {id} is not an image of images.tsv", path.display())));
        }
        found.insert(id.to_string(), path);
    }
    let mut builds = Vec::new();
    for image in &images.images {
        let Some(path) = found.get(&image.id) else { continue };
        let what = path.display().to_string();
        let text = std::fs::read_to_string(path).map_err(|e| Error::new(format!("read {what}: {e}")))?;
        let file = read_functions(&text, &what)?;
        drop(text);
        if file.image_id != image.id {
            return Err(Error::new(format!("{what}: the export names image {}", file.image_id)));
        }
        if file.program_sha256 != image.sha256 {
            return Err(Error::new(format!("{what}: program_sha256 is not the sha256 of {} in images.tsv", image.id)));
        }
        let mut functions: Vec<u32> = file.functions.iter().map(|f| f.va).collect();
        functions.sort_unstable();
        builds.push(Build { image_id: image.id.clone(), platform: image.platform, functions });
    }
    Ok(builds)
}

/// The lineages TSV text: header, then one row per function.
pub fn lineages_text(l: &Lineages) -> String {
    let mut text = format!("{LINEAGES_HEADER}\n");
    for r in &l.rows {
        text.push_str(&format!("{}\t{}\t0x{:08x}\t{}\n", r.lineage, r.image_id, r.va, r.joined_by));
    }
    text
}

/// The contradictions TSV text: header, then one row per contradicted lineage.
pub fn contradictions_text(l: &Lineages) -> String {
    let mut text = format!("{CONTRADICTIONS_HEADER}\n");
    for c in &l.contradictions {
        text.push_str(&format!("{}\t{}\t{}\n", c.lineage, c.functions.join(" "), c.pairs.join("; ")));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xmap::Pairs;

    fn build(id: &str, platform: Platform, functions: &[u32]) -> Build {
        Build { image_id: id.into(), platform, functions: functions.to_vec() }
    }

    fn pairs(a: &str, b: &str, p: &[(u32, u32, Evidence)]) -> Pairs {
        Pairs {
            image_a: a.into(),
            image_b: b.into(),
            pairs: p.iter().map(|&(x, y, _)| (x, y)).collect(),
            evidence: p.iter().map(|&(_, _, e)| vec![e]).collect(),
        }
    }

    fn matches(sets: Vec<Pairs>) -> MatchesDir {
        MatchesDir { pairs: sets, conflicts_files: 0 }
    }

    fn refusal(image_a: &str, a: u32, image_b: &str, b: u32) -> BTreeSet<PairKey> {
        [(image_a.to_string(), a, image_b.to_string(), b)].into_iter().collect()
    }

    fn row<'l>(l: &'l Lineages, image: &str, va: u32) -> &'l Row {
        l.rows.iter().find(|r| r.image_id == image && r.va == va).unwrap()
    }

    #[test]
    fn a_chain_across_three_platforms_is_one_lineage_named_by_its_first_member() {
        let builds = [build("pc", Platform::Pc, &[1, 2]), build("x360", Platform::X360, &[11]), build("ps3", Platform::Ps3, &[21, 22])];
        let m = matches(vec![pairs("pc", "x360", &[(1, 11, Evidence::Bytes)]), pairs("x360", "ps3", &[(11, 21, Evidence::Callee)])]);
        let l = join(&builds, &m).unwrap();
        assert!(l.contradictions.is_empty());
        for va in [1, 11, 21] {
            let image = match va {
                1 => "pc",
                11 => "x360",
                _ => "ps3",
            };
            assert_eq!(row(&l, image, va).lineage, "pc:0x00000001");
        }
        assert_eq!(row(&l, "pc", 1).joined_by, "bytes");
        assert_eq!(row(&l, "x360", 11).joined_by, "bytes,callee");
        assert_eq!(row(&l, "ps3", 21).joined_by, "callee");
        assert_eq!(row(&l, "pc", 2).lineage, "pc:0x00000002");
        assert_eq!(row(&l, "pc", 2).joined_by, "-");
        assert_eq!(l.rows.len(), 5, "every function of every build is one row");
        assert_eq!(l.by_platforms.get("pc+x360+ps3"), Some(&1));
        assert_eq!(l.by_platforms.get("pc"), Some(&1));
    }

    #[test]
    fn two_functions_of_one_build_in_one_lineage_are_a_contradiction_and_stay_apart() {
        let builds = [build("pc", Platform::Pc, &[1, 2]), build("x360", Platform::X360, &[11])];
        let m = matches(vec![pairs("pc", "x360", &[(1, 11, Evidence::Bytes), (2, 11, Evidence::String)])]);
        let l = join(&builds, &m).unwrap();
        assert_eq!(l.contradictions.len(), 1);
        let c = &l.contradictions[0];
        assert_eq!(c.functions, vec!["pc:0x00000001", "pc:0x00000002", "x360:0x0000000b"]);
        assert_eq!(c.pairs, vec!["pc:0x00000001 -> x360:0x0000000b (bytes)", "pc:0x00000002 -> x360:0x0000000b (string)"]);
        for (image, va) in [("pc", 1), ("pc", 2), ("x360", 11)] {
            let r = row(&l, image, va);
            assert_eq!((r.lineage.as_str(), r.joined_by.as_str()), (format!("{image}:0x{va:08x}").as_str(), "-"));
        }
    }

    #[test]
    fn a_contradiction_reached_through_a_third_build_is_found_too() {
        let builds = [build("pc", Platform::Pc, &[1, 2]), build("x360", Platform::X360, &[11]), build("ps3", Platform::Ps3, &[21])];
        let m = matches(vec![pairs("pc", "x360", &[(1, 11, Evidence::Bytes)]), pairs("ps3", "x360", &[(21, 11, Evidence::Lua)]), pairs("pc", "ps3", &[(2, 21, Evidence::Slot)])]);
        let l = join(&builds, &m).unwrap();
        assert_eq!(l.contradictions.len(), 1);
        assert_eq!(l.contradictions[0].functions.len(), 4);
        assert!(l.rows.iter().all(|r| r.joined_by == "-"));
    }

    #[test]
    fn the_result_does_not_depend_on_the_order_of_the_pairs() {
        let builds = [build("pc", Platform::Pc, &[1, 2, 3]), build("x360", Platform::X360, &[11, 12])];
        let p1 = pairs("pc", "x360", &[(1, 11, Evidence::Bytes), (2, 12, Evidence::Callee)]);
        let p2 = pairs("x360", "pc", &[(12, 2, Evidence::Callee)]);
        let forward = join(&builds, &matches(vec![p1.clone(), p2.clone()])).unwrap();
        let backward = join(&builds, &matches(vec![p2, p1])).unwrap();
        assert_eq!(forward, backward);
    }

    #[test]
    fn a_pair_naming_no_function_of_its_export_is_an_error() {
        let builds = [build("pc", Platform::Pc, &[1]), build("x360", Platform::X360, &[11])];
        let e = join(&builds, &matches(vec![pairs("pc", "x360", &[(9, 11, Evidence::Bytes)])])).unwrap_err();
        assert!(e.to_string().contains("0x00000009"), "{e}");
    }

    #[test]
    fn a_pairs_file_of_an_image_without_an_export_is_an_error() {
        let builds = [build("pc", Platform::Pc, &[1])];
        let e = join(&builds, &matches(vec![pairs("pc", "x360", &[])])).unwrap_err();
        assert!(e.to_string().contains("x360"), "{e}");
    }

    #[test]
    fn a_listed_pair_naming_no_function_is_left_out_and_counted() {
        let builds = [build("pc", Platform::Pc, &[1, 2]), build("x360", Platform::X360, &[11])];
        let m = matches(vec![pairs("pc", "x360", &[(1, 11, Evidence::Bytes), (2, 99, Evidence::Vtable)])]);
        let l = join_refusing(&builds, &m, &refusal("pc", 2, "x360", 99)).unwrap();
        assert_eq!(l.refused_pairs, 1);
        assert_eq!(row(&l, "pc", 2).lineage, "pc:0x00000002");
        assert_eq!(row(&l, "pc", 2).joined_by, "-");
        assert_eq!(row(&l, "pc", 1).lineage, "pc:0x00000001");
        assert_eq!(l.rows.len(), 3);
    }

    #[test]
    fn an_unlisted_pair_naming_no_function_fails_the_join_and_every_one_is_named() {
        let builds = [build("pc", Platform::Pc, &[1]), build("x360", Platform::X360, &[11])];
        let m = matches(vec![pairs("pc", "x360", &[(1, 99, Evidence::Vtable), (1, 98, Evidence::Lua)])]);
        let e = join_refusing(&builds, &m, &refusal("pc", 1, "x360", 99)).unwrap_err().to_string();
        assert!(e.contains("1 pairs name an address") && e.contains("pc 0x00000001 -> x360 0x00000062 (lua)"), "{e}");
    }

    #[test]
    fn a_refused_pair_whose_two_functions_exist_is_stale() {
        let builds = [build("pc", Platform::Pc, &[1]), build("x360", Platform::X360, &[11])];
        let m = matches(vec![pairs("pc", "x360", &[(1, 11, Evidence::Bytes)])]);
        let e = join_refusing(&builds, &m, &refusal("pc", 1, "x360", 11)).unwrap_err().to_string();
        assert!(e.contains("two functions exist"), "{e}");
    }

    #[test]
    fn a_refused_pair_no_matches_file_holds_is_an_error() {
        let builds = [build("pc", Platform::Pc, &[1]), build("x360", Platform::X360, &[11])];
        let m = matches(vec![pairs("pc", "x360", &[(1, 11, Evidence::Bytes)])]);
        let e = join_refusing(&builds, &m, &refusal("pc", 5, "x360", 55)).unwrap_err().to_string();
        assert!(e.contains("no matches file holds"), "{e}");
    }

    #[test]
    fn the_refused_list_must_have_its_header_no_duplicates_and_a_reason() {
        let ok = format!("{REFUSALS_HEADER}\npc\t0x00000001\tx360\t0x0000000b\tvtable\tslot is no function\n");
        assert_eq!(parse_refusals(&ok, "t").unwrap().len(), 1);
        let dup = format!("{ok}pc\t0x00000001\tx360\t0x0000000b\tvtable\tagain\n");
        assert!(parse_refusals(&dup, "t").unwrap_err().to_string().contains("listed twice"));
        assert!(parse_refusals("a\tb\n", "t").is_err());
        let no_reason = format!("{REFUSALS_HEADER}\npc\t0x00000001\tx360\t0x0000000b\tvtable\t \n");
        assert!(parse_refusals(&no_reason, "t").unwrap_err().to_string().contains("no reason"));
    }
}
