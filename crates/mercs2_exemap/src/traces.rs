//! Every trace a function is on: the roots each function can be reached from, found over every edge the walk
//! applied ([`crate::reach::Outcome::edges`]). `reach` keeps one root per function; this keeps them all.
//!
//! Method. The walk's edges from the roots (not the second walk from the `lua-registered` functions) form a graph
//! over addresses. Its strongly connected groups ("circles") are found with an iterative Tarjan pass, so no
//! recursion runs over the game's graphs. Tarjan numbers each group after every group it can reach, so the groups
//! form an acyclic graph that is walked once from the highest number down: each root has a bit, and a group's bit
//! set is the union of the bits of the groups above it. Two strengths are kept apart:
//! - `by_calls`: direct calls and jumps only (kinds `call`, `jmp`, `return`, `thunk`, `import`, `body`);
//! - `by_everything`: every edge kind.
//!
//! Script tables carry the same way, as bits over the tables of the roots, along the calls strength.
//! `steps` is the fewest edges from any root, over every edge kind, from one breadth-first pass from all roots.
//!
//! Checks; any failure is an error. (1) Every edge has a kind the walk writes. (2) Over every edge, the roots reach
//! exactly the functions and the external addresses the walk reached. (3) For a fixed-seed sample of roots, a plain
//! breadth-first walk from that root alone finds exactly the nodes whose bit it has, in both strengths. Also printed,
//! not checked: how far the walk from that root alone (`reach::walk` with one root) differs from its graph set.
//!
//! Files, prefixed `<image_id>.`:
//! - `edges.tsv`: `from`, `to`, `kind`, `site` (hex addresses; `site` is blank when the edge is on no instruction).
//!   The walk's edges from the roots. A data object or a vtable is a node: its address is the `from` or `to`.
//! - `roots.tsv`: `number`, `name` (the script's name for the root, `entry` for the PE entry), `script_table`
//!   (the part before the last dot of the name; `-` for the entry), `function`.
//! - `traces.tsv`: `function`, `circle_by_calls` and `circle_by_everything` (the group's number in that strength),
//!   `roots_by_calls` and `script_tables_by_calls` (comma lists of root numbers and table names; blank when none),
//!   `roots_by_everything` (a count), `steps` (blank when no root reaches the function).

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::Instant;

use crate::reach::{self, Class, Edge, Inputs, Outcome};
use crate::Error;

/// The edge kinds a direct call or jump writes. Every other kind goes through a table, a slot, data, a vtable or a root.
const DIRECT_KINDS: [&str; 6] = ["call", "jmp", "return", "thunk", "import", "body"];

/// The walk's edges from the roots as a graph: node `n` is `addr[n]`, and the edges leaving it are the positions
/// `offsets[n]..offsets[n + 1]` of `to` and `direct`.
struct Graph {
    addr: Vec<u32>,
    index: HashMap<u32, usize>,
    offsets: Vec<usize>,
    to: Vec<usize>,
    direct: Vec<bool>,
}

fn intern(index: &mut HashMap<u32, usize>, addr: &mut Vec<u32>, a: u32) -> usize {
    *index.entry(a).or_insert_with(|| {
        addr.push(a);
        addr.len() - 1
    })
}

impl Graph {
    /// The graph of the edges of the walk from the roots (`phase2` edges are left out). Roots are nodes even with no edge.
    fn build(edges: &[Edge], roots: &[u32]) -> Graph {
        let mut addr: Vec<u32> = Vec::new();
        let mut index: HashMap<u32, usize> = HashMap::new();
        for &r in roots {
            intern(&mut index, &mut addr, r);
        }
        let phase1: Vec<&Edge> = edges.iter().filter(|e| !e.phase2).collect();
        let ends: Vec<(usize, usize)> = phase1
            .iter()
            .map(|e| {
                (
                    intern(&mut index, &mut addr, e.from),
                    intern(&mut index, &mut addr, e.to),
                )
            })
            .collect();
        let n = addr.len();
        let mut offsets = vec![0usize; n + 1];
        for &(from, _) in &ends {
            offsets[from + 1] += 1;
        }
        for i in 0..n {
            offsets[i + 1] += offsets[i];
        }
        let mut fill = offsets.clone();
        let mut to = vec![0usize; ends.len()];
        let mut direct = vec![false; ends.len()];
        for (e, &(from, dest)) in phase1.iter().zip(&ends) {
            let at = fill[from];
            fill[from] += 1;
            to[at] = dest;
            direct[at] = DIRECT_KINDS.contains(&e.kind);
        }
        Graph {
            addr,
            index,
            offsets,
            to,
            direct,
        }
    }

    fn nodes(&self) -> usize {
        self.addr.len()
    }

    fn node(&self, a: u32) -> Option<usize> {
        self.index.get(&a).copied()
    }
}

/// The strongly connected groups of a graph: `of[n]` is node `n`'s group. A group is numbered after every group it
/// can reach, so every edge between two groups runs from a higher number to a lower one.
struct Groups {
    of: Vec<usize>,
    count: usize,
    size: Vec<usize>,
}

/// Iterative Tarjan over the edges `keep` accepts. The explicit call stack holds each node and the next edge to read.
fn groups(g: &Graph, keep: &dyn Fn(usize) -> bool) -> Groups {
    const UNVISITED: usize = usize::MAX;
    let n = g.nodes();
    let mut index = vec![UNVISITED; n];
    let mut low = vec![0usize; n];
    let mut on_stack = vec![false; n];
    let mut stack: Vec<usize> = Vec::new();
    let mut of = vec![UNVISITED; n];
    let mut count = 0usize;
    let mut next_index = 0usize;
    let mut calls: Vec<(usize, usize)> = Vec::new();
    for root in 0..n {
        if index[root] != UNVISITED {
            continue;
        }
        index[root] = next_index;
        low[root] = next_index;
        next_index += 1;
        stack.push(root);
        on_stack[root] = true;
        calls.push((root, g.offsets[root]));
        while let Some(top) = calls.last_mut() {
            let v = top.0;
            if top.1 < g.offsets[v + 1] {
                let e = top.1;
                top.1 += 1;
                if !keep(e) {
                    continue;
                }
                let w = g.to[e];
                if index[w] == UNVISITED {
                    index[w] = next_index;
                    low[w] = next_index;
                    next_index += 1;
                    stack.push(w);
                    on_stack[w] = true;
                    calls.push((w, g.offsets[w]));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
            } else {
                calls.pop();
                if low[v] == index[v] {
                    while let Some(w) = stack.pop() {
                        on_stack[w] = false;
                        of[w] = count;
                        if w == v {
                            break;
                        }
                    }
                    count += 1;
                }
                if let Some(parent) = calls.last() {
                    let p = parent.0;
                    low[p] = low[p].min(low[v]);
                }
            }
        }
    }
    let mut size = vec![0usize; count];
    for &c in &of {
        size[c] += 1;
    }
    Groups { of, count, size }
}

/// Bit sets, one row per group: bit `b` of row `c` is set when a seed with bit `b` lies on a group that reaches `c`.
struct GroupBits {
    words: usize,
    rows: Vec<u64>,
}

impl GroupBits {
    fn new(groups: usize, bits: usize) -> GroupBits {
        let words = bits.div_ceil(64).max(1);
        GroupBits {
            words,
            rows: vec![0; groups * words],
        }
    }

    fn set(&mut self, row: usize, bit: usize) {
        self.rows[row * self.words + bit / 64] |= 1 << (bit % 64);
    }

    fn row(&self, row: usize) -> &[u64] {
        &self.rows[row * self.words..(row + 1) * self.words]
    }

    fn has(&self, row: usize, bit: usize) -> bool {
        self.rows[row * self.words + bit / 64] & (1 << (bit % 64)) != 0
    }

    fn count(&self, row: usize) -> usize {
        self.row(row).iter().map(|w| w.count_ones() as usize).sum()
    }

    /// The set bits of a row, ascending.
    fn bits(&self, row: usize) -> Vec<usize> {
        let mut out = Vec::new();
        for (i, word) in self.row(row).iter().enumerate() {
            let mut w = *word;
            while w != 0 {
                out.push(i * 64 + w.trailing_zeros() as usize);
                w &= w - 1;
            }
        }
        out
    }
}

/// Carries the seed bits down the groups: a group's row becomes the union of the rows of the groups above it.
fn carry(
    g: &Graph,
    groups: &Groups,
    keep: &dyn Fn(usize) -> bool,
    seeds: &[(usize, usize)],
    bits: usize,
) -> GroupBits {
    let mut out = GroupBits::new(groups.count, bits);
    for &(node, bit) in seeds {
        out.set(groups.of[node], bit);
    }
    // Every group above a group is finished before the group's own edges are read.
    let mut by_group: Vec<usize> = (0..g.nodes()).collect();
    by_group.sort_unstable_by_key(|&n| std::cmp::Reverse(groups.of[n]));
    let mut carried = vec![0u64; out.words];
    for u in by_group {
        let c = groups.of[u];
        if out.row(c).iter().all(|w| *w == 0) {
            continue;
        }
        carried.copy_from_slice(out.row(c));
        for e in g.offsets[u]..g.offsets[u + 1] {
            let d = groups.of[g.to[e]];
            if keep(e) && d != c {
                for (dst, src) in out.rows[d * out.words..(d + 1) * out.words]
                    .iter_mut()
                    .zip(&carried)
                {
                    *dst |= *src;
                }
            }
        }
    }
    out
}

/// The fewest edges from any of `sources` to each node (`u32::MAX` when none reaches it), one breadth-first pass.
fn fewest_steps(g: &Graph, sources: &[usize], keep: &dyn Fn(usize) -> bool) -> Vec<u32> {
    let mut dist = vec![u32::MAX; g.nodes()];
    let mut queue: VecDeque<usize> = VecDeque::new();
    for &s in sources {
        if dist[s] == u32::MAX {
            dist[s] = 0;
            queue.push_back(s);
        }
    }
    while let Some(u) = queue.pop_front() {
        for e in g.offsets[u]..g.offsets[u + 1] {
            let v = g.to[e];
            if keep(e) && dist[v] == u32::MAX {
                dist[v] = dist[u] + 1;
                queue.push_back(v);
            }
        }
    }
    dist
}

/// The script's name of a root (`lua:Sound.CueSound` is `Sound.CueSound`) and its script table (`Sound`; `-` for the entry).
fn root_name_and_table(label: &str) -> (String, String) {
    let name = label.strip_prefix("lua:").unwrap_or(label).to_string();
    let table = name
        .rsplit_once('.')
        .map_or("-".to_string(), |(t, _)| t.to_string());
    (name, table)
}

/// The class a function's root count falls in, for the report.
fn root_class(count: usize) -> usize {
    match count {
        0 => 0,
        1 => 1,
        2..=5 => 2,
        6..=19 => 3,
        _ => 4,
    }
}

const ROOT_CLASS_NAMES: [&str; 5] = ["0", "1", "2 to 5", "6 to 19", "20 or more"];

/// Everything the outputs and the checks read, computed once.
struct Analysis {
    graph: Graph,
    groups_calls: Groups,
    groups_all: Groups,
    roots_calls: GroupBits,
    roots_all: GroupBits,
    tables_calls: GroupBits,
    tables: Vec<String>,
    names: Vec<(String, String)>,
    steps: Vec<u32>,
    /// Each root's node, by root number.
    root_nodes: Vec<usize>,
}

fn analyse(inp: &Inputs, out: &Outcome) -> Analysis {
    let root_addrs: Vec<u32> = inp.roots.iter().map(|r| r.1).collect();
    let graph = Graph::build(&out.edges, &root_addrs);
    let root_nodes: Vec<usize> = root_addrs.iter().filter_map(|&a| graph.node(a)).collect();
    let names: Vec<(String, String)> = inp
        .roots
        .iter()
        .map(|(label, _)| root_name_and_table(label))
        .collect();
    let mut tables: Vec<String> = Vec::new();
    for (_, t) in &names {
        if t != "-" && !tables.contains(t) {
            tables.push(t.clone());
        }
    }
    let root_seeds: Vec<(usize, usize)> = root_nodes
        .iter()
        .copied()
        .enumerate()
        .map(|(i, n)| (n, i))
        .collect();
    let table_seeds: Vec<(usize, usize)> = names
        .iter()
        .enumerate()
        .filter_map(|(i, (_, t))| {
            tables
                .iter()
                .position(|x| x == t)
                .map(|k| (root_nodes[i], k))
        })
        .collect();
    let all = |_e: usize| true;
    let direct = |e: usize| graph.direct[e];
    let groups_calls = groups(&graph, &direct);
    let groups_all = groups(&graph, &all);
    let roots_calls = carry(&graph, &groups_calls, &direct, &root_seeds, inp.roots.len());
    let roots_all = carry(&graph, &groups_all, &all, &root_seeds, inp.roots.len());
    let tables_calls = carry(&graph, &groups_calls, &direct, &table_seeds, tables.len());
    let steps = fewest_steps(&graph, &root_nodes, &all);
    Analysis {
        graph,
        groups_calls,
        groups_all,
        roots_calls,
        roots_all,
        tables_calls,
        tables,
        names,
        steps,
        root_nodes,
    }
}

fn fail(message: String) -> Error {
    Error::new(message)
}

/// Writes the three files and prints the report. Errors when a check fails.
pub fn write(
    inp: &Inputs,
    out: &Outcome,
    image_id: &str,
    dir: &Path,
    sample: usize,
    seed: u64,
) -> Result<(), Error> {
    let started = Instant::now();
    std::fs::create_dir_all(dir)
        .map_err(|e| fail(format!("cannot create {}: {e}", dir.display())))?;
    if let Some(bad) = out.edges.iter().find(|e| e.kind == "unknown") {
        return Err(fail(format!(
            "an edge of the walk has no known kind: 0x{:08x} -> 0x{:08x}",
            bad.from, bad.to
        )));
    }
    let t_analysis = Instant::now();
    let a = analyse(inp, out);
    let g = &a.graph;
    println!(
        "graph: nodes {}, edges {} (the walk from the roots), roots {}, script tables {}; groups: by calls {}, by everything {} ({} ms)",
        g.nodes(),
        g.to.len(),
        inp.roots.len(),
        a.tables.len(),
        a.groups_calls.count,
        a.groups_all.count,
        t_analysis.elapsed().as_millis()
    );
    report_kinds(out);
    check_reached(inp, out, &a)?;
    let sampled = sample_roots(inp.roots.len(), sample, seed);
    check_samples(inp, &a, &sampled)?;
    report_strengths(inp, &a);
    one_root_walks(inp, &a, &sampled);
    write_edges(out, &dir.join(format!("{image_id}.edges.tsv")))?;
    write_roots(inp, &a.names, &dir.join(format!("{image_id}.roots.tsv")))?;
    write_traces(inp, &a, &dir.join(format!("{image_id}.traces.tsv")))?;
    let sa = start_analysis(inp, out);
    check_start_partition(inp, &sa)?;
    let sampled_starts = sample_roots(sa.starts.len(), sample, seed);
    check_start_sample(inp, &sa, &sampled_starts)?;
    report_starts(out, &sa);
    write_starts(&sa, &dir.join(format!("{image_id}.starts.tsv")))?;
    write_start_traces(inp, &sa, &dir.join(format!("{image_id}.start_traces.tsv")))?;
    println!(
        "wrote {} ({} ms in all)",
        dir.display(),
        started.elapsed().as_millis()
    );
    Ok(())
}

fn report_kinds(out: &Outcome) {
    let mut by_kind: Vec<(&str, usize)> = Vec::new();
    for e in out.edges.iter().filter(|e| !e.phase2) {
        match by_kind.iter_mut().find(|(k, _)| *k == e.kind) {
            Some(entry) => entry.1 += 1,
            None => by_kind.push((e.kind, 1)),
        }
    }
    by_kind.sort();
    println!("edges by kind (the walk from the roots):");
    for (k, n) in &by_kind {
        println!(
            "  {k}\t{n}\t{}",
            if DIRECT_KINDS.contains(k) {
                "direct"
            } else {
                "through a table, data or a root"
            }
        );
    }
}

fn report_strengths(inp: &Inputs, a: &Analysis) {
    for (strength, rows, grp) in [
        ("by calls", &a.roots_calls, &a.groups_calls),
        ("by everything", &a.roots_all, &a.groups_all),
    ] {
        let mut hist = [0usize; 5];
        for &va in inp.functions.keys() {
            let count = a.graph.node(va).map_or(0, |n| rows.count(grp.of[n]));
            hist[root_class(count)] += 1;
        }
        println!(
            "roots per function, {strength} ({} functions):",
            inp.functions.len()
        );
        for (name, n) in ROOT_CLASS_NAMES.iter().zip(hist) {
            println!("  {name}\t{n}");
        }
        let largest = (0..grp.count)
            .max_by_key(|&c| (grp.size[c], std::cmp::Reverse(c)))
            .unwrap_or(0);
        let largest_functions = (0..a.graph.nodes())
            .filter(|&n| grp.of[n] == largest && inp.functions.contains_key(&a.graph.addr[n]))
            .count();
        println!("largest circle, {strength}: {} nodes, {largest_functions} functions (circle {largest})", grp.size.get(largest).copied().unwrap_or(0));
    }
    let max_steps = a
        .steps
        .iter()
        .filter(|s| **s != u32::MAX)
        .max()
        .copied()
        .unwrap_or(0);
    println!("steps: fewest edges from any root, largest {max_steps}");
}

/// Check 2: over every edge, the roots reach exactly the functions and the external addresses the walk reached.
fn check_reached(inp: &Inputs, out: &Outcome, a: &Analysis) -> Result<(), Error> {
    let graph_reaches = |addr: u32| {
        a.graph
            .node(addr)
            .is_some_and(|n| a.roots_all.count(a.groups_all.of[n]) > 0)
    };
    let walk_reaches = |addr: u32| {
        matches!(out.class.get(&addr), Some(Class::Reached(_))) || out.external.contains_key(&addr)
    };
    let mut wrong: Vec<String> = Vec::new();
    let mut wrong_count = 0usize;
    let mut reached = 0usize;
    for addr in inp
        .functions
        .keys()
        .copied()
        .chain(out.external.keys().copied())
    {
        let (by_graph, by_walk) = (graph_reaches(addr), walk_reaches(addr));
        if by_walk {
            reached += 1;
        }
        if by_graph != by_walk {
            wrong_count += 1;
            if wrong.len() < 5 {
                wrong.push(format!(
                    "0x{addr:08x} (walk {by_walk}, roots over every edge {by_graph})"
                ));
            }
        }
    }
    if wrong_count > 0 {
        return Err(fail(format!("roots over every edge do not reach the walk's set: {wrong_count} addresses differ, e.g. {}", wrong.join(", "))));
    }
    println!("check: roots over every edge reach exactly the walk's {reached} functions and external addresses");
    Ok(())
}

/// A fixed-seed draw of `sample` root numbers, without repeats (splitmix64).
fn sample_roots(roots: usize, sample: usize, seed: u64) -> Vec<usize> {
    let mut pool: Vec<usize> = (0..roots).collect();
    let mut state = seed;
    let mut picked = Vec::new();
    while picked.len() < sample.min(roots) && !pool.is_empty() {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        let k = (z % pool.len() as u64) as usize;
        picked.push(pool.swap_remove(k));
    }
    picked
}

/// Check 3: for each sampled root, a plain breadth-first walk over the edges from that root alone finds exactly the
/// nodes whose bit for it is set, in both strengths.
fn check_samples(inp: &Inputs, a: &Analysis, sampled: &[usize]) -> Result<(), Error> {
    let g = &a.graph;
    let all = |_e: usize| true;
    let direct = |e: usize| g.direct[e];
    for &i in sampled {
        let src = a.root_nodes[i];
        let by_calls = fewest_steps(g, &[src], &direct);
        let by_everything = fewest_steps(g, &[src], &all);
        for n in 0..g.nodes() {
            if (by_calls[n] != u32::MAX) != a.roots_calls.has(a.groups_calls.of[n], i) {
                return Err(fail(format!(
                    "root {i} (0x{:08x}), by calls: node 0x{:08x} disagrees with the carried set",
                    inp.roots[i].1, g.addr[n]
                )));
            }
            if (by_everything[n] != u32::MAX) != a.roots_all.has(a.groups_all.of[n], i) {
                return Err(fail(format!("root {i} (0x{:08x}), by everything: node 0x{:08x} disagrees with the carried set", inp.roots[i].1, g.addr[n])));
            }
        }
    }
    println!("check: {} sampled roots: a plain walk from each finds exactly its carried set, by calls and by everything", sampled.len());
    Ok(())
}

/// Printed, not checked: `reach::walk` from one sampled root alone against that root's set by everything. The walk
/// starts a start that a neighbouring anchor makes live only once that anchor is walked, so a lone root can differ.
fn one_root_walks(inp: &Inputs, a: &Analysis, sampled: &[usize]) {
    let mut roots_differing = 0usize;
    let mut functions_differing = 0usize;
    for &i in sampled {
        let mut alone = inp.clone();
        alone.roots = vec![inp.roots[i].clone()];
        let one = reach::walk(&alone);
        let mut differing = 0usize;
        for &va in inp.functions.keys() {
            let by_walk = matches!(one.class.get(&va), Some(Class::Reached(_)));
            let by_graph = a
                .graph
                .node(va)
                .is_some_and(|n| a.roots_all.has(a.groups_all.of[n], i));
            if by_walk != by_graph {
                differing += 1;
            }
        }
        functions_differing += differing;
        roots_differing += usize::from(differing > 0);
    }
    println!("info: reach::walk from one sampled root alone differs from its set by everything for {roots_differing} of {} roots ({functions_differing} function differences)", sampled.len());
}

fn write_edges(out: &Outcome, path: &Path) -> Result<(), Error> {
    let mut w = create(path)?;
    let mut text = String::from("from\tto\tkind\tsite\n");
    for e in out.edges.iter().filter(|e| !e.phase2) {
        let site = e.site.map_or(String::new(), |s| format!("0x{s:08x}"));
        text.push_str(&format!(
            "0x{:08x}\t0x{:08x}\t{}\t{site}\n",
            e.from, e.to, e.kind
        ));
    }
    put(&mut w, text.as_bytes(), path)?;
    finish(w, path)
}

fn write_roots(inp: &Inputs, names: &[(String, String)], path: &Path) -> Result<(), Error> {
    let mut w = create(path)?;
    let mut text = String::from("number\tname\tscript_table\tfunction\n");
    for (i, ((_, va), (name, table))) in inp.roots.iter().zip(names).enumerate() {
        text.push_str(&format!("{i}\t{name}\t{table}\t0x{va:08x}\n"));
    }
    put(&mut w, text.as_bytes(), path)?;
    finish(w, path)
}

fn write_traces(inp: &Inputs, a: &Analysis, path: &Path) -> Result<(), Error> {
    let mut w = create(path)?;
    let mut text = String::from("function\tcircle_by_calls\tcircle_by_everything\troots_by_calls\tscript_tables_by_calls\troots_by_everything\tsteps\n");
    for &va in inp.functions.keys() {
        match a.graph.node(va) {
            Some(n) => {
                let (c, every) = (a.groups_calls.of[n], a.groups_all.of[n]);
                let roots: Vec<String> =
                    a.roots_calls.bits(c).iter().map(usize::to_string).collect();
                let tables: Vec<&str> = a
                    .tables_calls
                    .bits(c)
                    .iter()
                    .map(|&t| a.tables[t].as_str())
                    .collect();
                let steps = if a.steps[n] == u32::MAX {
                    String::new()
                } else {
                    a.steps[n].to_string()
                };
                let roots_all = a.roots_all.count(every);
                text.push_str(&format!(
                    "0x{va:08x}\t{c}\t{every}\t{}\t{}\t{roots_all}\t{steps}\n",
                    roots.join(","),
                    tables.join(",")
                ));
            }
            None => text.push_str(&format!("0x{va:08x}\t\t\t\t\t0\t\n")),
        }
    }
    put(&mut w, text.as_bytes(), path)?;
    finish(w, path)
}

fn create(path: &Path) -> Result<BufWriter<std::fs::File>, Error> {
    std::fs::File::create(path)
        .map(BufWriter::new)
        .map_err(|e| fail(format!("cannot write {}: {e}", path.display())))
}

fn put(w: &mut BufWriter<std::fs::File>, bytes: &[u8], path: &Path) -> Result<(), Error> {
    w.write_all(bytes)
        .map_err(|e| fail(format!("cannot write {}: {e}", path.display())))
}

fn finish(mut w: BufWriter<std::fs::File>, path: &Path) -> Result<(), Error> {
    w.flush()
        .map_err(|e| fail(format!("cannot write {}: {e}", path.display())))
}

// ---- The starts strength ----
//
// A start is a place from which the walk's direct edges and jump-slot words are followed: a root, a vtable, a data
// place (a table), or a function whose address code takes (a callback). A function's starts are the starts that
// reach it. The static-initializer table (`static_init` in the function tables) is not a start: the functions it
// names, and what only they reach, are `startup`. A FuncInfo place (an exception table) is not a start either: its
// funclets belong to the function that names it, so each such function gets an edge to every funclet.

/// The kinds by which a data place names a function.
const PLACE_KINDS: [&str; 6] = [
    "table",
    "declared-table",
    "data-chain",
    "eh-funclet",
    "table-slot",
    "vtable-live",
];

/// The kinds by which a function refers to a place or to a function.
const REFER_KINDS: [&str; 4] = ["vtable-ref", "object", "table-ref", "takes-address"];

/// The kinds a start follows: the direct kinds, and `slot` (the image's own word in a jump slot).
fn starts_follow(kind: &str) -> bool {
    DIRECT_KINDS.contains(&kind) || kind == "slot"
}

/// A start: a root, a vtable, a data place or a callback, and the functions it names directly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Start {
    /// `root`, `vtable`, `table` or `callback`.
    pub kind: &'static str,
    /// The script's name (roots), the class (vtables), the export's name (callbacks, unless Ghidra gave a placeholder);
    /// blank when nothing names it.
    pub name: String,
    pub addr: u32,
    /// The functions that refer to it (blank for a root).
    pub refer: Vec<u32>,
    /// The functions it names directly.
    pub seeds: Vec<u32>,
}

/// What one function has in the starts strength.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FunctionStarts {
    /// The starts that reach it, ascending.
    pub starts: Vec<usize>,
    /// Reached only from the static-initializer table: the entries and what only they reach.
    pub startup: bool,
    /// Its set: functions with exactly the same starts share it. `None` when it has no start.
    pub set: Option<usize>,
}

/// The starts strength over one image.
pub struct StartAnalysis {
    pub starts: Vec<Start>,
    /// Every function of the export, by address.
    pub by_function: BTreeMap<u32, FunctionStarts>,
    /// Per set: its starts, and how many functions have them.
    pub sets: Vec<(Vec<usize>, usize)>,
    /// Functions each start reaches, by start number.
    pub reaches: Vec<usize>,
    /// Places whose functions are exception-handling (FuncInfo) records: none is a start.
    pub eh_places: usize,
    /// Table places inside another place's extent: not starts of their own.
    pub nested: usize,
    /// Vtables of the image no function refers to (not starts).
    pub vtables_unlinked: usize,
    /// Entries of the static-initializer table (startup, not starts).
    pub startup_entries: Vec<u32>,
    /// The starts graph the sets were carried over (the check walks it).
    graph: Graph,
}

/// The name a function's export gives it, or blank when only Ghidra's placeholder is there.
fn export_name(f: &reach::Function) -> String {
    if f.name.starts_with("FUN_") || f.name.starts_with("thunk_FUN_") {
        String::new()
    } else {
        f.name.clone()
    }
}

/// Where a place's extent ends: the walk's object extent, the vtable's slots, or the declared table's end.
fn place_end(inp: &Inputs, out: &Outcome, p: u32) -> u32 {
    if let Some(&end) = out.objects.get(&p) {
        return end;
    }
    if let Some(vt) = inp.vtables.get(&p) {
        let last = vt.slots.iter().map(|s| s.0).max().map_or(0, |s| s + 1);
        return p + 4 * last;
    }
    if let Some(d) = inp.declared.iter().find(|d| d.0 == p) {
        return d.1;
    }
    p
}

/// Computes the starts of one image, the starts each function has, the startup mark and the sets.
pub fn start_analysis(inp: &Inputs, out: &Outcome) -> StartAnalysis {
    let phase1: Vec<&Edge> = out.edges.iter().filter(|e| !e.phase2).collect();
    let is_fn = |a: u32| inp.functions.contains_key(&a);
    // place -> the functions it names; function or place -> the functions that refer to it; callback -> its takers.
    let mut seeds: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    let mut refer: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    let mut takers: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    let mut eh: BTreeSet<u32> = BTreeSet::new();
    for e in &phase1 {
        if !is_fn(e.from)
            && is_fn(e.to)
            && PLACE_KINDS.contains(&e.kind)
            && !out.external.contains_key(&e.from)
        {
            seeds.entry(e.from).or_default().insert(e.to);
        }
        if is_fn(e.from) {
            if REFER_KINDS.contains(&e.kind) {
                refer.entry(e.to).or_default().insert(e.from);
            }
            if e.kind == "takes-address" && is_fn(e.to) {
                takers.entry(e.to).or_default().insert(e.from);
            }
        }
        if e.kind == "eh-funclet" {
            eh.insert(e.from);
        }
    }
    let static_tables: BTreeSet<u32> = inp
        .declared
        .iter()
        .filter(|d| d.2 == "static_init")
        .map(|d| d.0)
        .collect();
    let startup_entries: Vec<u32> = {
        let mut v: BTreeSet<u32> = BTreeSet::new();
        for t in &static_tables {
            v.extend(seeds.get(t).into_iter().flatten().copied());
        }
        v.into_iter().collect()
    };
    let eh_places = eh.iter().filter(|p| seeds.contains_key(p)).count();

    // The places, in address order: a table inside another place's extent is not a start of its own.
    let mut vtable_starts: Vec<Start> = Vec::new();
    let mut table_starts: Vec<Start> = Vec::new();
    let mut vtables_unlinked = 0usize;
    for &v in inp.vtables.keys() {
        if !refer.contains_key(&v) {
            vtables_unlinked += 1;
        }
    }
    let mut container_end = 0u32;
    let mut nested = 0usize;
    for (&p, names) in &seeds {
        let vtable = inp.vtables.get(&p);
        let is_container = vtable.is_some() || eh.contains(&p) || static_tables.contains(&p);
        if !is_container && p < container_end {
            nested += 1;
            continue;
        }
        container_end = container_end.max(place_end(inp, out, p));
        if eh.contains(&p) || static_tables.contains(&p) {
            continue;
        }
        let start = Start {
            kind: if vtable.is_some() { "vtable" } else { "table" },
            name: vtable.map_or(String::new(), |vt| vt.class.clone()),
            addr: p,
            refer: refer.get(&p).into_iter().flatten().copied().collect(),
            seeds: names.iter().copied().collect(),
        };
        if vtable.is_some() {
            if refer.contains_key(&p) {
                vtable_starts.push(start);
            }
        } else {
            table_starts.push(start);
        }
    }

    let mut starts: Vec<Start> = inp
        .roots
        .iter()
        .map(|(label, va)| Start {
            kind: "root",
            name: root_name_and_table(label).0,
            addr: *va,
            refer: Vec::new(),
            seeds: vec![*va],
        })
        .collect();
    starts.extend(vtable_starts);
    starts.extend(table_starts);
    for (&x, takers_of) in &takers {
        let name = inp.functions.get(&x).map_or(String::new(), export_name);
        starts.push(Start {
            kind: "callback",
            name,
            addr: x,
            refer: takers_of.iter().copied().collect(),
            seeds: vec![x],
        });
    }

    // The starts graph: the followed edges, and each FuncInfo place's funclets as edges of the functions that name it.
    let mut follow: Vec<Edge> = phase1
        .iter()
        .filter(|e| starts_follow(e.kind))
        .map(|e| (*e).clone())
        .collect();
    for o in &eh {
        for &f in refer.get(o).into_iter().flatten() {
            for &l in seeds.get(o).into_iter().flatten() {
                follow.push(Edge {
                    from: f,
                    to: l,
                    kind: "eh-funclet",
                    site: None,
                    phase2: false,
                });
            }
        }
    }
    let mut nodes: Vec<u32> = inp.functions.keys().copied().collect();
    nodes.extend(seeds.values().flatten().copied());
    nodes.extend(inp.roots.iter().map(|r| r.1));
    let graph = Graph::build(&follow, &nodes);
    let all = |_e: usize| true;
    let gs = groups(&graph, &all);
    let mut seed_pairs: Vec<(usize, usize)> = Vec::new();
    for (i, s) in starts.iter().enumerate() {
        for f in &s.seeds {
            if let Some(n) = graph.node(*f) {
                seed_pairs.push((n, i));
            }
        }
    }
    let bits = carry(&graph, &gs, &all, &seed_pairs, starts.len());
    let entry_nodes: Vec<usize> = startup_entries
        .iter()
        .filter_map(|a| graph.node(*a))
        .collect();
    let from_entries = fewest_steps(&graph, &entry_nodes, &all);

    let mut by_function: BTreeMap<u32, FunctionStarts> = BTreeMap::new();
    let mut reaches = vec![0usize; starts.len()];
    let mut set_of: HashMap<Vec<usize>, usize> = HashMap::new();
    let mut sets: Vec<(Vec<usize>, usize)> = Vec::new();
    for &f in inp.functions.keys() {
        let (list, startup) = match graph.node(f) {
            Some(n) => {
                let list = bits.bits(gs.of[n]);
                let startup = list.is_empty() && from_entries[n] != u32::MAX;
                (list, startup)
            }
            None => (Vec::new(), false),
        };
        for &s in &list {
            reaches[s] += 1;
        }
        let set = if list.is_empty() {
            None
        } else {
            let next = sets.len();
            let id = *set_of.entry(list.clone()).or_insert(next);
            if id == next {
                sets.push((list.clone(), 0));
            }
            sets[id].1 += 1;
            Some(id)
        };
        by_function.insert(
            f,
            FunctionStarts {
                starts: list,
                startup,
                set,
            },
        );
    }
    StartAnalysis {
        starts,
        by_function,
        sets,
        reaches,
        eh_places,
        nested,
        vtables_unlinked,
        startup_entries,
        graph,
    }
}

/// Check 4: every function has starts, or is `startup`, or neither: exactly one.
fn check_start_partition(inp: &Inputs, sa: &StartAnalysis) -> Result<(), Error> {
    let mut counts = [0usize; 3];
    for &f in inp.functions.keys() {
        let fs = &sa.by_function[&f];
        let has = !fs.starts.is_empty();
        if has && fs.startup {
            return Err(fail(format!(
                "function 0x{f:08x} has starts and is marked startup"
            )));
        }
        counts[if has {
            0
        } else if fs.startup {
            1
        } else {
            2
        }] += 1;
    }
    println!(
        "check: every function is in exactly one of has-starts {}, startup {}, neither {}",
        counts[0], counts[1], counts[2]
    );
    Ok(())
}

/// Check 5: from each sampled start, a plain breadth-first walk over the starts graph finds exactly the functions the
/// carried set gives that start.
fn check_start_sample(inp: &Inputs, sa: &StartAnalysis, sampled: &[usize]) -> Result<(), Error> {
    let all = |_e: usize| true;
    for &s in sampled {
        let sources: Vec<usize> = sa.starts[s]
            .seeds
            .iter()
            .filter_map(|f| sa.graph.node(*f))
            .collect();
        let dist = fewest_steps(&sa.graph, &sources, &all);
        for &f in inp.functions.keys() {
            let carried = sa.by_function[&f].starts.contains(&s);
            let walked = sa
                .graph
                .node(f)
                .is_some_and(|n| dist[n] != u32::MAX);
            if carried != walked {
                return Err(fail(format!(
                    "start {s} (0x{:08x}): function 0x{f:08x} is {} by the carried set and {} by the plain walk",
                    sa.starts[s].addr,
                    if carried { "in" } else { "out" },
                    if walked { "reached" } else { "not reached" }
                )));
            }
        }
    }
    println!(
        "check: {} sampled starts: a plain walk from each finds exactly its carried set",
        sampled.len()
    );
    Ok(())
}

/// The report of the starts: functions by number of starts, the sets, and the functions with no start.
fn report_starts(out: &Outcome, sa: &StartAnalysis) {
    let mut kinds = [0usize; 4];
    for s in &sa.starts {
        kinds[match s.kind {
            "root" => 0,
            "vtable" => 1,
            "table" => 2,
            _ => 3,
        }] += 1;
    }
    println!(
        "starts: {} (roots {}, vtables {}, tables {}, callbacks {}); static_init entries {} (startup, not starts); \
         FuncInfo places {} (their funclets follow their functions); tables nested in another place {}; vtables no function refers to {}",
        sa.starts.len(), kinds[0], kinds[1], kinds[2], kinds[3], sa.startup_entries.len(), sa.eh_places, sa.nested, sa.vtables_unlinked
    );
    const BUCKETS: [&str; 7] = ["0", "0, startup", "1", "2 to 5", "6 to 19", "20 to 99", "100 or more"];
    let mut hist = [0usize; 7];
    for fs in sa.by_function.values() {
        let n = fs.starts.len();
        let bucket = match (n, fs.startup) {
            (0, true) => 1,
            (0, false) => 0,
            (1, _) => 2,
            (2..=5, _) => 3,
            (6..=19, _) => 4,
            (20..=99, _) => 5,
            _ => 6,
        };
        hist[bucket] += 1;
    }
    println!("functions by number of starts:");
    for (name, n) in BUCKETS.iter().zip(hist) {
        println!("  {name}\t{n}");
    }
    println!("sets: {} (functions with the same starts share one)", sa.sets.len());
    let mut largest: Vec<usize> = (0..sa.sets.len()).collect();
    largest.sort_by_key(|&i| (std::cmp::Reverse(sa.sets[i].1), i));
    println!("twenty largest sets (set, functions, starts):");
    for &i in largest.iter().take(20) {
        let (list, count) = &sa.sets[i];
        let shown: Vec<String> = list.iter().take(8).map(|s| s.to_string()).collect();
        let more = if list.len() > 8 {
            format!(" (+{})", list.len() - 8)
        } else {
            String::new()
        };
        println!(
            "  {i}\t{count}\t{} starts: {}{more}",
            list.len(),
            shown.join(",")
        );
    }
    // The functions with no start and no startup mark: what leads to them.
    let mut incoming: BTreeMap<u32, BTreeSet<&str>> = BTreeMap::new();
    for e in out.edges.iter().filter(|e| !e.phase2) {
        if sa.by_function.contains_key(&e.to) {
            incoming.entry(e.to).or_default().insert(e.kind);
        }
    }
    let neither: Vec<u32> = sa
        .by_function
        .iter()
        .filter(|(_, fs)| fs.starts.is_empty() && !fs.startup)
        .map(|(f, _)| *f)
        .collect();
    let never_reached = neither
        .iter()
        .filter(|f| !matches!(out.class.get(*f), Some(Class::Reached(_))))
        .count();
    let mut by_kind: BTreeMap<&str, usize> = BTreeMap::new();
    let mut no_edge = 0usize;
    for f in &neither {
        match incoming.get(f) {
            None => no_edge += 1,
            Some(kinds) => {
                for k in kinds {
                    *by_kind.entry(*k).or_default() += 1;
                }
            }
        }
    }
    println!(
        "functions with no start and no startup mark: {}; the walk never reached {}; with no incoming edge {}",
        neither.len(),
        never_reached,
        no_edge
    );
    println!("  functions with an incoming edge of each kind (a function may have several):");
    for (k, n) in &by_kind {
        println!("    {k}\t{n}");
    }
}

fn write_starts(sa: &StartAnalysis, path: &Path) -> Result<(), Error> {
    let mut w = create(path)?;
    let mut text = String::from("number\tkind\tname\taddress\trefer\tholds\treaches\n");
    for (i, s) in sa.starts.iter().enumerate() {
        let refer: Vec<String> = s.refer.iter().map(|a| format!("0x{a:08x}")).collect();
        text.push_str(&format!(
            "{i}\t{}\t{}\t0x{:08x}\t{}\t{}\t{}\n",
            s.kind,
            s.name,
            s.addr,
            refer.join(","),
            s.seeds.len(),
            sa.reaches[i]
        ));
    }
    put(&mut w, text.as_bytes(), path)?;
    finish(w, path)
}

fn write_start_traces(inp: &Inputs, sa: &StartAnalysis, path: &Path) -> Result<(), Error> {
    let mut w = create(path)?;
    let mut text = String::from("function\tnumber_of_starts\tstarts\tstartup\tset\n");
    for &f in inp.functions.keys() {
        let fs = &sa.by_function[&f];
        let starts: Vec<String> = fs.starts.iter().map(usize::to_string).collect();
        let set = fs.set.map_or(String::new(), |s| s.to_string());
        text.push_str(&format!(
            "0x{f:08x}\t{}\t{}\t{}\t{set}\n",
            fs.starts.len(),
            starts.join(","),
            if fs.startup { "yes" } else { "no" }
        ));
    }
    put(&mut w, text.as_bytes(), path)?;
    finish(w, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge(from: u32, to: u32, kind: &'static str) -> Edge {
        Edge {
            from,
            to,
            kind,
            site: None,
            phase2: false,
        }
    }

    #[test]
    fn a_circle_is_one_group_and_its_roots_reach_the_tail() {
        // 1 -> 2 -> 1 is a circle; 2 -> 3 leaves it; root 9 reaches 2, so 3 as well.
        let edges = [
            edge(1, 2, "call"),
            edge(2, 1, "call"),
            edge(2, 3, "call"),
            edge(9, 2, "call"),
        ];
        let g = Graph::build(&edges, &[1, 9]);
        let grp = groups(&g, &|_| true);
        assert_eq!(
            grp.count, 3,
            "the circle {{1, 2}}, then {{3}} and the root {{9}}"
        );
        assert_eq!(grp.of[g.node(1).unwrap()], grp.of[g.node(2).unwrap()]);
        let seeds = [(g.node(1).unwrap(), 0usize), (g.node(9).unwrap(), 1)];
        let bits = carry(&g, &grp, &|_| true, &seeds, 2);
        assert_eq!(bits.bits(grp.of[g.node(3).unwrap()]), vec![0, 1]);
        assert_eq!(bits.bits(grp.of[g.node(1).unwrap()]), vec![0, 1]);
    }

    #[test]
    fn a_table_edge_is_not_a_call() {
        let edges = [edge(1, 2, "table"), edge(3, 2, "call")];
        let g = Graph::build(&edges, &[1, 3]);
        let direct = |e: usize| g.direct[e];
        let grp = groups(&g, &direct);
        let seeds = [(g.node(1).unwrap(), 0usize), (g.node(3).unwrap(), 1)];
        let bits = carry(&g, &grp, &direct, &seeds, 2);
        assert_eq!(
            bits.bits(grp.of[g.node(2).unwrap()]),
            vec![1],
            "only root 3 reaches 2 by a call"
        );
    }

    #[test]
    fn a_phase_two_edge_is_not_in_the_graph() {
        let mut late = edge(1, 2, "call");
        late.phase2 = true;
        let g = Graph::build(&[late], &[1]);
        assert_eq!(g.node(2), None);
    }

    #[test]
    fn a_chain_of_a_hundred_thousand_functions_needs_no_recursion() {
        let n = 100_000u32;
        let edges: Vec<Edge> = (0..n - 1)
            .map(|i| edge(0x1000 + i, 0x1000 + i + 1, "call"))
            .collect();
        let g = Graph::build(&edges, &[0x1000]);
        let grp = groups(&g, &|_| true);
        assert_eq!(grp.count, n as usize);
        let seeds = [(g.node(0x1000).unwrap(), 0usize)];
        let bits = carry(&g, &grp, &|_| true, &seeds, 1);
        assert_eq!(bits.count(grp.of[g.node(0x1000 + n - 1).unwrap()]), 1);
        let dist = fewest_steps(&g, &[g.node(0x1000).unwrap()], &|_| true);
        assert_eq!(dist[g.node(0x1000 + n - 1).unwrap()], n - 1);
    }

    fn inputs_with_functions(functions: &[u32]) -> Inputs {
        let mut inp = Inputs::default();
        for &f in functions {
            inp.functions.insert(
                f,
                reach::Function {
                    va: f,
                    name: format!("FUN_{f:08x}"),
                    ..Default::default()
                },
            );
        }
        inp
    }

    #[test]
    fn a_table_inside_another_places_extent_is_one_start() {
        let inp = inputs_with_functions(&[0x100, 0x200]);
        let mut out = Outcome::default();
        out.edges = vec![edge(0x1000, 0x100, "table"), edge(0x1010, 0x200, "table")];
        out.objects.insert(0x1000, 0x1040);
        out.objects.insert(0x1010, 0x1020);
        let sa = start_analysis(&inp, &out);
        let tables: Vec<&Start> = sa.starts.iter().filter(|s| s.kind == "table").collect();
        assert_eq!(tables.len(), 1, "only the outer place is a start");
        assert_eq!(tables[0].addr, 0x1000);
        assert_eq!(sa.nested, 1);
        assert!(sa.by_function[&0x200].starts.is_empty());
    }

    #[test]
    fn a_startup_helper_that_a_real_start_also_reaches_is_not_startup() {
        let mut inp = inputs_with_functions(&[0x3000, 0x3050, 0x3100, 0x3200, 0x4000]);
        inp.declared = vec![(0x2000, 0x2100, "static_init".to_string())];
        inp.roots = vec![("lua:A.r".to_string(), 0x4000)];
        let mut out = Outcome::default();
        out.edges = vec![
            edge(0x2000, 0x3000, "declared-table"),
            edge(0x2000, 0x3100, "declared-table"),
            edge(0x3000, 0x3050, "call"),
            edge(0x3000, 0x3200, "call"),
            edge(0x3100, 0x3200, "call"),
            edge(0x4000, 0x3200, "call"),
        ];
        let sa = start_analysis(&inp, &out);
        assert!(sa.by_function[&0x3000].startup, "an entry of the static table");
        assert!(sa.by_function[&0x3050].startup, "only the entries reach it");
        assert!(!sa.by_function[&0x3200].startup, "a root reaches it too");
        assert_eq!(sa.by_function[&0x3200].starts, vec![0]);
        assert!(sa.starts.iter().all(|s| s.addr != 0x2000), "the static table is no start");
    }

    #[test]
    fn a_funclet_follows_the_function_that_names_its_info_record() {
        let mut inp = inputs_with_functions(&[0x4000, 0x5100, 0x6000]);
        inp.roots = vec![("entry".to_string(), 0x4000)];
        let mut out = Outcome::default();
        out.edges = vec![
            edge(0x4000, 0x6000, "call"),
            edge(0x6000, 0x5000, "object"),
            edge(0x5000, 0x5100, "eh-funclet"),
        ];
        out.objects.insert(0x5000, 0x5010);
        let sa = start_analysis(&inp, &out);
        assert_eq!(sa.eh_places, 1);
        assert!(sa.starts.iter().all(|s| s.addr != 0x5000), "the info record is no start");
        assert_eq!(sa.by_function[&0x5100].starts, vec![0]);
    }

    #[test]
    fn functions_with_the_same_starts_share_a_set() {
        let mut inp = inputs_with_functions(&[0x4000, 0x7000, 0x7100, 0x7200]);
        inp.roots = vec![("entry".to_string(), 0x4000)];
        let mut out = Outcome::default();
        out.edges = vec![
            edge(0x4000, 0x7000, "call"),
            edge(0x4000, 0x7100, "call"),
            edge(0x4000, 0x7200, "call"),
            edge(0x9000, 0x7000, "table"),
            edge(0x9000, 0x7100, "table"),
        ];
        let sa = start_analysis(&inp, &out);
        let (a, b, c) = (&sa.by_function[&0x7000], &sa.by_function[&0x7100], &sa.by_function[&0x7200]);
        assert_eq!(a.starts, vec![0, 1]);
        assert_eq!(a.set, b.set, "the same starts, the same set");
        assert_ne!(a.set, c.set, "C has the root alone");
        assert_eq!(c.starts, vec![0]);
    }

    #[test]
    fn a_root_name_gives_its_script_table() {
        assert_eq!(
            root_name_and_table("lua:Sound.CueSound"),
            ("Sound.CueSound".to_string(), "Sound".to_string())
        );
        assert_eq!(
            root_name_and_table("entry"),
            ("entry".to_string(), "-".to_string())
        );
        assert_eq!(
            root_name_and_table("lua:A.B.C"),
            ("A.B.C".to_string(), "A.B".to_string())
        );
    }

    #[test]
    fn the_sample_is_fixed_by_its_seed_and_has_no_repeats() {
        let a = sample_roots(700, 50, 1);
        assert_eq!(a, sample_roots(700, 50, 1));
        let mut b = a.clone();
        b.sort_unstable();
        b.dedup();
        assert_eq!(b.len(), 50);
    }
}
