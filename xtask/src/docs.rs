//! `cargo xtask docs check|generate` — keep the Markdown documentation true to the code.
//!
//! `check` reports every finding and fails on any. It reads the tracked `*.md` files of a repository
//! (`--repo`, this workspace by default), other than those `.gitattributes` marks
//! `linguist-vendored` or `-linguist-documentation`, and checks:
//!
//! * **links** — every relative link names a tracked file, and every `#anchor` a heading of it;
//!   every link to this workspace's GitHub `blob/main` / `tree/main` names one of its files. In the
//!   notes repository, every link this workspace makes into it names one of its files;
//! * **crate paths** — every `crates/…` file a document names is a file of this workspace;
//! * **private references** — no document cites the maintainers' private notes (`memory/…`), which
//!   nobody else can open;
//! * **`covers:`** — every entry names a tracked file or directory;
//! * **covered changes** (with `--base`) — a document whose covered file changed since `--base` was
//!   itself changed, or a commit carries a `Docs-checked: <document>: <reason>` trailer;
//! * **CLI flags** — a `docs/cli/` page lists exactly the flags the sources it covers accept;
//! * **generated sections** — the text between `<!-- generated:NAME -->` and `<!-- /generated -->`
//!   is what `generate` writes.
//!
//! # `covers:`
//!
//! ```text
//! ---
//! covers: [crates/mercs2_formats/src/texture.rs, crates/mercs2_formats/src/texsize.rs]
//! ---
//! ```
//!
//! The front matter is the one `tools/corpus_mcp/src/knowledge.js` of the notes repository reads;
//! `covers` is the list of files whose behaviour the document describes. A path ending in `/` covers
//! everything below it. In a repository other than this one, an entry starting `wad:` names a file of
//! this workspace (`--wad`); its changes cannot be seen from there, so such an entry is checked to
//! exist and nothing more.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

#[path = "../../crates/mercs2_quartermaster/tests/common/github_anchor.rs"]
mod github_anchor;
use github_anchor::github_anchor;

/// This workspace on GitHub; a link into it from another repository is checked against `--wad`.
const WAD_BLOB: &str = "https://github.com/Mercenaries-Fan-Build/mercs2-wad-simulator/";
/// The notes repository on GitHub; this workspace's links into it are checked when it is the one read.
const NOTES_BLOB: &str = "https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/";
const TRAILER: &str = "Docs-checked";

/// `cargo xtask docs …`.
pub fn run(args: &[String]) -> ExitCode {
    let opts = match Opts::parse(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            eprintln!("usage: cargo xtask docs check [--repo DIR] [--wad DIR] [--base REF]");
            eprintln!("       cargo xtask docs generate [--repo DIR] [--wad DIR]");
            return ExitCode::from(2);
        }
    };
    let result = match opts.mode {
        Mode::Check => check(&opts),
        Mode::Generate => generate(&opts).map(|_| Vec::new()),
    };
    match result {
        Err(e) => {
            eprintln!("docs: {e}");
            ExitCode::from(2)
        }
        Ok(findings) if findings.is_empty() => ExitCode::SUCCESS,
        Ok(findings) => {
            for f in &findings {
                println!("{f}");
            }
            println!("docs: {} finding(s)", findings.len());
            ExitCode::FAILURE
        }
    }
}

enum Mode {
    Check,
    Generate,
}

struct Opts {
    mode: Mode,
    /// The repository whose documents are read.
    repo: PathBuf,
    /// This workspace.
    wad: PathBuf,
    base: Option<String>,
}

impl Opts {
    fn parse(args: &[String]) -> Result<Opts, String> {
        let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let here = here.canonicalize().map_err(|e| format!("{}: {e}", here.display()))?;
        let mode = match args.first().map(String::as_str) {
            Some("check") => Mode::Check,
            Some("generate") => Mode::Generate,
            other => return Err(format!("docs needs `check` or `generate`, not {other:?}")),
        };
        let mut opts = Opts { mode, repo: here.clone(), wad: here, base: None };
        let mut rest = args[1..].iter();
        while let Some(flag) = rest.next() {
            let value = rest.next().ok_or_else(|| format!("{flag} needs a value"))?;
            let dir = || Path::new(value).canonicalize().map_err(|e| format!("{flag} {value}: {e}"));
            match flag.as_str() {
                "--repo" => opts.repo = dir()?,
                "--wad" => opts.wad = dir()?,
                "--base" => opts.base = Some(value.clone()),
                _ => return Err(format!("unknown argument {flag}")),
            }
        }
        Ok(opts)
    }

    /// Whether the documents are this workspace's own.
    fn own(&self) -> bool {
        self.repo == self.wad
    }
}

// ── The repository ──────────────────────────────────────────────────────────────────────────────

fn git(repo: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        return Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
    }
    String::from_utf8(out.stdout).map_err(|e| format!("git {}: {e}", args.join(" ")))
}

/// The files a checkout of the repository holds: tracked ones, and new ones not yet added, less any
/// deleted from the work tree.
fn files(repo: &Path) -> Result<BTreeSet<String>, String> {
    let list = |args: &[&str]| -> Result<Vec<String>, String> {
        Ok(git(repo, args)?.split('\0').filter(|s| !s.is_empty()).map(str::to_string).collect())
    };
    let gone: BTreeSet<String> = list(&["ls-files", "-z", "--deleted"])?.into_iter().collect();
    let mut all: BTreeSet<String> =
        list(&["ls-files", "-z", "--cached", "--others", "--exclude-standard"])?.into_iter().collect();
    all.retain(|f| !gone.contains(f));
    Ok(all)
}

/// Whether `path` names a file, or a directory of files, among `files`.
fn exists(files: &BTreeSet<String>, path: &str) -> bool {
    let dir = format!("{}/", path.trim_end_matches('/'));
    (!path.ends_with('/') && files.contains(path))
        || files.range(dir.clone()..).next().is_some_and(|f| f.starts_with(&dir))
}

/// A Markdown document.
struct Doc {
    path: String,
    text: String,
    covers: Vec<String>,
}

/// Every document, less those the repository's `.gitattributes` marks `-linguist-documentation` (a
/// test's input that happens to be Markdown) or `linguist-vendored`: another
/// project's, shipped here as it is.
fn docs(repo: &Path, files: &BTreeSet<String>) -> Result<Vec<Doc>, String> {
    let all: Vec<&String> = files.iter().filter(|f| f.ends_with(".md")).collect();
    let mut args = vec!["check-attr", "-z", "linguist-vendored", "linguist-documentation", "--"];
    args.extend(all.iter().map(|f| f.as_str()));
    let attrs = git(repo, &args)?;
    // `-z` output: path, attribute, value, each ended by a NUL.
    let fields: Vec<&str> = attrs.split('\0').collect();
    let not_ours: BTreeSet<&str> = fields
        .chunks(3)
        .filter(|c| c.len() == 3)
        .filter(|c| match c[1] {
            "linguist-vendored" => matches!(c[2], "set" | "true"),
            _ => matches!(c[2], "unset" | "false"),
        })
        .map(|c| c[0])
        .collect();
    all.into_iter()
        .filter(|f| !not_ours.contains(f.as_str()))
        .map(|f| {
            let bytes = std::fs::read(repo.join(f)).map_err(|e| format!("{f}: {e}"))?;
            let text = String::from_utf8(bytes)
                .map_err(|e| format!("{f}: not UTF-8 at byte {}", e.utf8_error().valid_up_to()))?;
            Ok(Doc { covers: list_key(&text, "covers"), path: f.clone(), text })
        })
        .collect()
}

/// The values of a list key in a document's front matter: `key: value`, `key: [a, b]` or a block
/// list of `- item` lines. The rules are `parseYamlLite`'s in the notes repository's `knowledge.js`.
fn list_key(text: &str, key: &str) -> Vec<String> {
    let mut lines = text.lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return Vec::new();
    }
    let clean = |s: &str| s.trim().trim_matches(|c| c == '"' || c == '\'').to_string();
    let mut out = Vec::new();
    let mut in_list = false;
    for line in lines {
        let line = line.trim_end();
        if line.starts_with("---") {
            break;
        }
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        if let Some(item) = line.trim_start().strip_prefix("- ") {
            if in_list {
                out.push(clean(item));
            }
            continue;
        }
        if line.starts_with(char::is_whitespace) {
            continue;
        }
        in_list = false;
        let Some((k, v)) = line.split_once(':') else { continue };
        if k.trim() != key {
            continue;
        }
        let v = v.trim();
        if v.is_empty() {
            in_list = true;
        } else if let Some(inner) = v.strip_prefix('[') {
            out.extend(inner.trim_end_matches(']').split(',').map(clean).filter(|s| !s.is_empty()));
        } else {
            out.push(clean(v));
        }
    }
    out
}

/// The document's lines with the text of fenced code blocks, inline code and HTML comments blanked,
/// so what is left is prose.
fn prose(text: &str) -> Vec<String> {
    let mut fence: Option<String> = None;
    let mut comment = false;
    text.lines()
        .map(|line| {
            let t = line.trim_start();
            if let Some(f) = &fence {
                if t.starts_with(f.as_str()) && t.trim_start_matches(f.chars().next().unwrap()).trim().is_empty() {
                    fence = None;
                }
                return String::new();
            }
            for mark in ['`', '~'] {
                let n = t.chars().take_while(|c| *c == mark).count();
                if n >= 3 && !(mark == '`' && t[n..].contains('`')) {
                    fence = Some(mark.to_string().repeat(n));
                    return String::new();
                }
            }
            let mut out = String::new();
            let mut rest = line;
            while !rest.is_empty() {
                if comment {
                    match rest.find("-->") {
                        Some(end) => {
                            comment = false;
                            rest = &rest[end + 3..];
                        }
                        None => rest = "",
                    }
                } else if rest.starts_with("<!--") {
                    comment = true;
                    rest = &rest[4..];
                } else if rest.starts_with('`') {
                    let n = rest.chars().take_while(|c| *c == '`').count();
                    let ticks = "`".repeat(n);
                    match rest[n..].find(&ticks) {
                        // Kept as a code-sized gap: the text inside still counts for a heading anchor.
                        Some(end) => {
                            out.push_str(&"\u{0}".repeat(end));
                            rest = &rest[n + end + n..];
                        }
                        None => {
                            out.push_str(&ticks);
                            rest = &rest[n..];
                        }
                    }
                } else {
                    let c = rest.chars().next().unwrap();
                    out.push(c);
                    rest = &rest[c.len_utf8()..];
                }
            }
            out
        })
        .collect()
}

// ── Checks ──────────────────────────────────────────────────────────────────────────────────────

fn check(opts: &Opts) -> Result<Vec<String>, String> {
    let files = files(&opts.repo)?;
    let wad_files = if opts.own() { files.clone() } else { self::files(&opts.wad)? };
    let docs = docs(&opts.repo, &files)?;
    if docs.is_empty() {
        return Err(format!("{} holds no Markdown document", opts.repo.display()));
    }
    let mut found = Vec::new();
    check_links(opts, &docs, &files, &wad_files, &mut found);
    check_crate_paths(&docs, &wad_files, &mut found);
    if !opts.own() {
        check_links_back(opts, &files, &wad_files, &mut found)?;
    }
    check_private(&docs, &mut found);
    check_covers_exist(opts, &docs, &files, &wad_files, &mut found);
    check_flags(opts, &docs, &mut found)?;
    for doc in &docs {
        let fresh = generated(doc, &opts.wad)?;
        if fresh != doc.text {
            found.push(format!("{}: a generated section is out of date; run `cargo xtask docs generate`", doc.path));
        }
    }
    if let Some(base) = &opts.base {
        check_covered_changes(opts, &docs, base, &mut found)?;
    }
    println!(
        "docs: {} documents, {} with `covers:`",
        docs.len(),
        docs.iter().filter(|d| !d.covers.is_empty()).count()
    );
    Ok(found)
}

/// The anchors of a document: its headings, `name=`/`id=` attributes and numbered repeats.
fn anchors(text: &str) -> BTreeSet<String> {
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut out = BTreeSet::new();
    let raw: Vec<&str> = text.lines().collect();
    for (i, line) in prose(text).iter().enumerate() {
        for attr in ["id=\"", "name=\""] {
            for (at, _) in line.match_indices(attr) {
                if let Some(end) = line[at + attr.len()..].find('"') {
                    out.insert(line[at + attr.len()..at + attr.len() + end].to_string());
                }
            }
        }
        if !line.starts_with('#') {
            continue;
        }
        let heading = raw[i].trim_start_matches('#').trim().trim_end_matches('#').trim();
        let anchor = github_anchor(&link_text(heading));
        let n = seen.entry(anchor.clone()).or_default();
        out.insert(if *n == 0 { anchor.clone() } else { format!("{anchor}-{n}") });
        *n += 1;
    }
    out
}

/// A heading with each `[text](target)` replaced by its text, which is what GitHub slugs.
fn link_text(heading: &str) -> String {
    let mut out = heading.to_string();
    while let Some(mid) = out.find("](") {
        let (Some(open), Some(close)) = (out[..mid].rfind('['), out[mid..].find(')')) else { break };
        out = format!("{}{}{}", &out[..open], &out[open + 1..mid], &out[mid + close + 1..]);
    }
    out
}

/// The targets of the Markdown links on a prose line.
fn link_targets(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(at) = rest.find("](") {
        rest = &rest[at + 2..];
        // A target may hold balanced parentheses.
        let mut depth = 1;
        let mut end = None;
        for (i, c) in rest.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                end = Some(i);
                break;
            }
        }
        let Some(end) = end else { break };
        let target = rest[..end].trim();
        let target = match target.strip_prefix('<').and_then(|t| t.split_once('>')) {
            Some((t, _)) => t,
            None => target.split_whitespace().next().unwrap_or(""),
        };
        if !target.is_empty() {
            out.push(target.to_string());
        }
        rest = &rest[end..];
    }
    // A reference definition: `[label]: target`.
    if let Some((label, target)) = line.trim_start().strip_prefix('[').and_then(|l| l.split_once("]:")) {
        if !label.contains(']') && !label.starts_with('^') {
            if let Some(t) = target.split_whitespace().next() {
                out.push(t.trim_matches(|c| c == '<' || c == '>').to_string());
            }
        }
    }
    out
}

fn unescape(s: &str) -> String {
    s.replace("%20", " ").replace("%28", "(").replace("%29", ")")
}

/// `target` resolved against the directory of `from`, or why it cannot be.
fn resolve(from: &str, target: &str) -> Result<String, &'static str> {
    let mut parts: Vec<&str> = if target.starts_with('/') {
        Vec::new()
    } else {
        from.rsplit_once('/').map_or(Vec::new(), |(d, _)| d.split('/').collect())
    };
    for p in target.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop().ok_or("leaves the repository")?;
            }
            p => parts.push(p),
        }
    }
    Ok(parts.join("/"))
}

fn check_links(
    opts: &Opts,
    docs: &[Doc],
    files: &BTreeSet<String>,
    wad_files: &BTreeSet<String>,
    found: &mut Vec<String>,
) {
    let own: BTreeMap<&str, BTreeSet<String>> = docs.iter().map(|d| (d.path.as_str(), anchors(&d.text))).collect();
    for doc in docs {
        for (i, line) in prose(&doc.text).iter().enumerate() {
            for target in link_targets(line) {
                let at = format!("{}:{}", doc.path, i + 1);
                let (path, anchor) = match target.split_once('#') {
                    Some((p, a)) => (p, Some(a)),
                    None => (target.as_str(), None),
                };
                if let Some(rest) = path.strip_prefix(WAD_BLOB) {
                    let Some(file) = rest.strip_prefix("blob/main/").or_else(|| rest.strip_prefix("tree/main/")) else {
                        continue;
                    };
                    if !exists(wad_files, &unescape(file)) {
                        found.push(format!("{at}: {target}: this workspace has no {file}"));
                    } else if let Some(a) = anchor.filter(|a| file.ends_with(".md") && !a.starts_with('L')) {
                        match std::fs::read_to_string(opts.wad.join(unescape(file))) {
                            Ok(text) if anchors(&text).contains(a) => {}
                            Ok(_) => found.push(format!("{at}: {target}: no heading #{a}")),
                            Err(e) => found.push(format!("{at}: {target}: {e}")),
                        }
                    }
                    continue;
                }
                if path.contains(':') && !path.contains('/') || path.split('/').next().is_some_and(|s| s.ends_with(':')) {
                    continue; // another scheme: https, mailto
                }
                let file = if path.is_empty() {
                    doc.path.clone()
                } else {
                    match resolve(&doc.path, &unescape(path)) {
                        Ok(f) => f,
                        Err(why) => {
                            found.push(format!("{at}: {target}: {why}"));
                            continue;
                        }
                    }
                };
                // Links to the repository's root directory resolve to the empty path.
                if !file.is_empty() && !exists(files, &file) {
                    found.push(format!("{at}: {target}: the repository has no {file}"));
                    continue;
                }
                if let (Some(a), Some(have)) = (anchor, own.get(file.as_str())) {
                    if !have.contains(a) {
                        found.push(format!("{at}: {target}: {file} has no heading #{a}"));
                    }
                }
            }
        }
    }
}

/// Paths to this workspace's crate files, named anywhere in a document.
fn check_crate_paths(docs: &[Doc], wad_files: &BTreeSet<String>, found: &mut Vec<String>) {
    for doc in docs {
        for (i, line) in doc.text.lines().enumerate() {
            for path in crate_paths(line) {
                if !wad_files.contains(&path) {
                    found.push(format!("{}:{}: names {path}, which this workspace does not have", doc.path, i + 1));
                }
            }
        }
    }
}

/// The `crates/…` file paths a line names, with or without the `tools/wad_simulator/` a path from the
/// notes repository starts with.
fn crate_paths(line: &str) -> Vec<String> {
    const EXTENSIONS: [&str; 6] = [".rs", ".toml", ".md", ".tsv", ".json", ".csv"];
    let mut out = Vec::new();
    for (at, n) in line.match_indices("crates/") {
        let before = line[..at].strip_suffix("tools/wad_simulator/").unwrap_or(&line[..at]);
        if before.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '/' | '.' | '-')) {
            continue;
        }
        let rest = &line[at + n.len()..];
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '/' | '.' | '-')))
            .unwrap_or(rest.len());
        let path = rest[..end].trim_end_matches(['.', '-']);
        // A glob or a placeholder (`crates/x/src/*.rs`, `crates/<name>/…`) names no one file.
        if !rest[path.len()..].starts_with(['*', '<', '{', '$']) && EXTENSIONS.iter().any(|e| path.ends_with(e)) {
            out.push(format!("crates/{path}"));
        }
    }
    out
}

/// This workspace's links, in documents and code comments, into the repository being read.
fn check_links_back(
    opts: &Opts,
    files: &BTreeSet<String>,
    wad_files: &BTreeSet<String>,
    found: &mut Vec<String>,
) -> Result<(), String> {
    for f in wad_files.iter().filter(|f| f.ends_with(".md") || f.ends_with(".rs")) {
        let text = std::fs::read_to_string(opts.wad.join(f)).map_err(|e| format!("{f}: {e}"))?;
        for (i, line) in text.lines().enumerate() {
            for target in links_back(line) {
                if !exists(files, &target) {
                    found.push(format!("wad:{f}:{}: links to {target}, which this repository does not have", i + 1));
                }
            }
        }
    }
    Ok(())
}

/// The paths a line links to on the notes repository's `main`.
fn links_back(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (at, _) in line.match_indices(NOTES_BLOB) {
        let rest = &line[at + NOTES_BLOB.len()..];
        let Some(path) = rest.strip_prefix("blob/main/").or_else(|| rest.strip_prefix("tree/main/")) else { continue };
        let end = path
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '>' | '"' | '`' | '#' | '?' | ',' | ';'))
            .unwrap_or(path.len());
        out.push(unescape(path[..end].trim_end_matches(['.', ':'])));
    }
    out
}

/// Citations of the maintainers' private notes.
fn check_private(docs: &[Doc], found: &mut Vec<String>) {
    for doc in docs {
        // `[[some-note]]` in prose; a name of one word is an index expression or a TOML table.
        for (i, line) in prose(&doc.text).iter().enumerate() {
            for (at, _) in line.match_indices("[[") {
                let name = line[at + 2..].split("]]").next().unwrap_or("");
                let note = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
                if line[at + 2..].contains("]]") && name.contains('-') && name.chars().all(note) {
                    found.push(format!("{}:{}: cites private notes: [[{name}]]", doc.path, i + 1));
                }
            }
        }
        for (i, line) in doc.text.lines().enumerate() {
            let lower = line.to_lowercase();
            // A note's file, under the notes directory: `memory/some-note` or `memory/note.md`. The
            // directory alone is not a note, nor is `memory/heap`.
            let file = line.match_indices("memory/").any(|(at, n)| {
                let rest = &line[at + n.len()..];
                let end = rest.find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')).unwrap_or(rest.len());
                let name = &rest[..end];
                let named = name.trim_matches('-').contains('-') || (!name.is_empty() && rest[end..].starts_with(".md"));
                named && !line[..at].ends_with("src/") && !line[..at].ends_with("in-")
            });
            let named = ["memory `", "memory [`", "memories `", "memory-catalogue", "memory.md"];
            if file || named.iter().any(|n| lower.contains(n)) {
                found.push(format!("{}:{}: cites private notes: {}", doc.path, i + 1, line.trim()));
            }
        }
    }
}

fn check_covers_exist(
    opts: &Opts,
    docs: &[Doc],
    files: &BTreeSet<String>,
    wad_files: &BTreeSet<String>,
    found: &mut Vec<String>,
) {
    for doc in docs {
        for c in &doc.covers {
            let ok = match c.strip_prefix("wad:") {
                Some(_) if opts.own() => false,
                Some(w) => exists(wad_files, w),
                None => exists(files, c),
            };
            if !ok {
                found.push(format!("{}: covers {c}, which does not exist", doc.path));
            }
        }
    }
}

/// The documents that had to change with the files they cover, and did not.
fn check_covered_changes(opts: &Opts, docs: &[Doc], base: &str, found: &mut Vec<String>) -> Result<(), String> {
    let range = format!("{base}...HEAD");
    let changed: BTreeSet<String> = git(&opts.repo, &["diff", "--name-only", "--no-renames", "-z", &range])?
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let mut checked: BTreeMap<String, String> = BTreeMap::new();
    // Read from the whole message: git's own trailer block is the last paragraph and only when every
    // line of it is `key: value`, which an attribution line of a bare address is not.
    let key = format!("{TRAILER}:");
    for line in git(&opts.repo, &["log", "--format=%B", &format!("{base}..HEAD")])?.lines() {
        let Some(line) = line.strip_prefix(&key).map(str::trim) else { continue };
        match line.split_once(':') {
            Some((doc, why)) if !why.trim().is_empty() => {
                if !docs.iter().any(|d| d.path == doc.trim()) {
                    found.push(format!("{TRAILER}: {line}: no document {}", doc.trim()));
                }
                checked.insert(doc.trim().to_string(), why.trim().to_string());
            }
            _ => found.push(format!("{TRAILER}: {line}: needs `<document>: <reason>`")),
        }
    }
    for doc in docs {
        if changed.contains(&doc.path) || checked.contains_key(&doc.path) {
            continue;
        }
        let hit: Vec<&String> = changed.iter().filter(|f| doc.covers.iter().any(|c| covers(c, f))).collect();
        if !hit.is_empty() {
            found.push(format!(
                "{}: covers {}, which changed since {base}; update the document, or add the commit trailer \
                 `{TRAILER}: {}: <why it still holds>`",
                doc.path,
                hit.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "),
                doc.path
            ));
        }
    }
    Ok(())
}

/// Whether the `covers:` entry `entry` covers `file`.
fn covers(entry: &str, file: &str) -> bool {
    entry == file || file.starts_with(&format!("{}/", entry.trim_end_matches('/')))
}

// ── CLI flags ───────────────────────────────────────────────────────────────────────────────────

/// Flags clap adds to every program.
const BUILT_IN: [&str; 2] = ["--help", "--version"];

/// The long flags a source file accepts: string literals spelling one, and clap `long` arguments.
fn source_flags(src: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let flag = |s: &str| -> Option<String> {
        let name: String = s.chars().take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-').collect();
        (name.starts_with(|c: char| c.is_ascii_lowercase())).then_some(name)
    };
    for (at, _) in src.match_indices("\"--") {
        let rest = &src[at + 3..];
        if let Some(name) = flag(rest).filter(|n| rest[n.len()..].starts_with('"')) {
            out.insert(format!("--{name}"));
        }
    }
    for (at, _) in src.match_indices("#[arg(") {
        let Some(end) = src[at..].find(")]") else { continue };
        let attr = &src[at + 6..at + end];
        let Some(long) = attr.split(',').map(str::trim).find(|a| *a == "long" || a.starts_with("long ") || a.starts_with("long="))
        else {
            continue;
        };
        if let Some((_, v)) = long.split_once('=') {
            out.insert(format!("--{}", v.trim().trim_matches('"')));
            continue;
        }
        // The argument is named after its field.
        let mut after = src[at + end + 2..].trim_start();
        while after.starts_with("#[") || after.starts_with("///") {
            after = match after.starts_with("///") {
                true => after.split_once('\n').map_or("", |(_, r)| r),
                false => after.split_once(']').map_or("", |(_, r)| r),
            }
            .trim_start();
        }
        let field = after.strip_prefix("pub ").unwrap_or(after);
        let name: String = field.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        out.insert(format!("--{}", name.replace('_', "-")));
    }
    out
}

/// The long flags a document mentions. On a `cargo run … -- …` line, only those after the `--`.
fn doc_flags(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in text.lines() {
        let line = match line.find("cargo ") {
            Some(at) => line[at..].split_once(" -- ").map_or("", |(_, r)| r),
            None => line,
        };
        for (at, _) in line.match_indices("--") {
            if line[..at].ends_with(|c: char| c.is_alphanumeric() || c == '-' || c == '_') {
                continue;
            }
            let name: String = line[at + 2..]
                .chars()
                .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
                .collect();
            let name = name.trim_end_matches('-');
            if name.starts_with(|c: char| c.is_ascii_lowercase()) {
                out.insert(format!("--{name}"));
            }
        }
    }
    out
}

/// Every `docs/cli/` page lists the flags the sources it covers accept, and no flag none of the
/// documented programs accepts.
fn check_flags(opts: &Opts, docs: &[Doc], found: &mut Vec<String>) -> Result<(), String> {
    let pages: Vec<&Doc> = docs.iter().filter(|d| d.path.starts_with("docs/cli/")).collect();
    let mut accepted: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for page in &pages {
        if page.covers.is_empty() {
            found.push(format!("{}: a CLI page needs `covers:`, the sources that read its flags", page.path));
        }
        let mut flags = BTreeSet::new();
        for c in &page.covers {
            let src = std::fs::read_to_string(opts.repo.join(c)).map_err(|e| format!("{}: covers {c}: {e}", page.path))?;
            flags.extend(source_flags(&src));
        }
        accepted.insert(&page.path, flags);
    }
    let any: BTreeSet<&str> = accepted.values().flatten().map(String::as_str).chain(BUILT_IN).collect();
    for page in &pages {
        let said = doc_flags(&page.text);
        for f in accepted[page.path.as_str()].difference(&said) {
            if !BUILT_IN.contains(&f.as_str()) {
                found.push(format!("{}: does not document {f}", page.path));
            }
        }
        for f in &said {
            if !any.contains(f.as_str()) {
                found.push(format!("{}: documents {f}, which no documented program accepts", page.path));
            }
        }
    }
    Ok(())
}

// ── Generated sections ──────────────────────────────────────────────────────────────────────────

fn generate(opts: &Opts) -> Result<(), String> {
    for doc in docs(&opts.repo, &files(&opts.repo)?)? {
        let fresh = generated(&doc, &opts.wad)?;
        if fresh != doc.text {
            std::fs::write(opts.repo.join(&doc.path), fresh).map_err(|e| format!("{}: {e}", doc.path))?;
            println!("wrote {}", doc.path);
        }
    }
    Ok(())
}

const OPEN: &str = "<!-- generated:";
const CLOSE: &str = "<!-- /generated -->";

/// The document with each generated section rewritten.
fn generated(doc: &Doc, wad: &Path) -> Result<String, String> {
    let mut out = String::new();
    let mut lines = doc.text.split_inclusive('\n');
    while let Some(line) = lines.next() {
        out.push_str(line);
        let Some(name) = line.trim().strip_prefix(OPEN).and_then(|r| r.strip_suffix("-->")) else { continue };
        let eol = if line.ends_with("\r\n") { "\r\n" } else { "\n" };
        let body = match name.trim() {
            "crates" => crate_table(wad)?,
            "tag-registry" => tag_tables(),
            other => return Err(format!("{}: no generated section is named {other:?}", doc.path)),
        };
        out.push_str(&body.replace('\n', eol));
        let close = lines
            .by_ref()
            .find(|l| l.trim() == CLOSE)
            .ok_or_else(|| format!("{}: {} has no {CLOSE}", doc.path, line.trim()))?;
        out.push_str(close);
    }
    Ok(out)
}

/// One row per workspace crate: its name and its `Cargo.toml` description.
fn crate_table(wad: &Path) -> Result<String, String> {
    let meta = cargo_metadata::MetadataCommand::new()
        .manifest_path(wad.join("Cargo.toml"))
        .no_deps()
        .exec()
        .map_err(|e| format!("cargo metadata: {e}"))?;
    let mut rows = BTreeMap::new();
    for p in meta.workspace_packages() {
        let about = p
            .description
            .as_deref()
            .ok_or_else(|| format!("{}: Cargo.toml has no `description`", p.name))?;
        let about = about.split_whitespace().collect::<Vec<_>>().join(" ");
        rows.insert(p.name.clone(), about.replace('|', "\\|").replace('<', "&lt;"));
    }
    let mut out = String::from("| Crate | What it is |\n|---|---|\n");
    for (name, about) in rows {
        out.push_str(&format!("| `{name}` | {about} |\n"));
    }
    Ok(out)
}

/// The rows of `mercs2_formats::tag_registry`, one table per subsystem.
fn tag_tables() -> String {
    use mercs2_formats::tag_registry::{Subsystem, TagInfo, Verify, TAG_REGISTRY};
    let subsystems = [
        Subsystem::UcfxAsset,
        Subsystem::D3dFormat,
        Subsystem::EntityRuntime,
        Subsystem::NetworkProto,
        Subsystem::LuaReflection,
        Subsystem::Misc,
    ];
    let of = |s: Subsystem| TAG_REGISTRY.iter().filter(move |t| t.subsystem == s);
    let count = |v: Verify| TAG_REGISTRY.iter().filter(|t| t.verify == v).count();
    let mut out = format!(
        "Totals: {} — {}\n\nStatus: Validated={}, Registered={}, NeedsInvestigation={}\n",
        TAG_REGISTRY.len(),
        subsystems.iter().map(|s| format!("{s:?}={}", of(*s).count())).collect::<Vec<_>>().join(", "),
        count(Verify::Validated),
        count(Verify::Registered),
        count(Verify::NeedsInvestigation)
    );
    for s in subsystems {
        let label = s.label();
        let (first, rest) = label.split_at(1);
        out.push_str(&format!("\n## {}{rest} ({s:?})\n\n| Tag | VA | Status | Notes |\n|-----|-----|--------|-------|\n", first.to_uppercase()));
        let mut rows: Vec<&TagInfo> = of(s).collect();
        rows.sort_by_key(|t| t.fourcc);
        for t in rows {
            out.push_str(&format!(
                "| `{}` | 0x{:08x} | {:?} | {} |\n",
                String::from_utf8_lossy(&t.fourcc),
                t.handler_va,
                t.verify,
                t.note.replace('|', "\\|").replace('<', "&lt;")
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tag_tables_hold_every_tag() {
        let rows = tag_tables().lines().filter(|l| l.starts_with("| `")).count();
        assert_eq!(rows, mercs2_formats::tag_registry::TAG_REGISTRY.len());
    }

    fn doc(path: &str, text: &str) -> Doc {
        Doc { path: path.into(), covers: list_key(text, "covers"), text: text.into() }
    }

    fn paths(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn covers_reads_every_list_form() {
        for text in [
            "---\ncovers: [a.rs, b/]\nstatus: current\n---\n# T\n",
            "---\nstatus: current\ncovers:\n  - a.rs\n  - \"b/\"\n---\n",
            "---\r\nstatus: current\r\ncovers: [a.rs, b/]\r\n---\r\n",
            "---\nwitness: |\n  covers: [not.rs]\ncovers:\n- a.rs\n- b/\n---\n",
        ] {
            assert_eq!(list_key(text, "covers"), ["a.rs", "b/"], "{text:?}");
        }
        assert_eq!(list_key("---\ncovers: a.rs\n---\n", "covers"), ["a.rs"]);
        assert!(list_key("# T\ncovers: [a.rs]\n", "covers").is_empty(), "front matter only");
    }

    #[test]
    fn exists_takes_files_and_directories() {
        let f = paths(&["a/b.rs", "a-c/d.rs"]);
        assert!(exists(&f, "a/b.rs") && exists(&f, "a") && exists(&f, "a/"));
        assert!(!exists(&f, "a/b") && !exists(&f, "a/b.rs/") && !exists(&f, "a-"));
    }

    #[test]
    fn links_are_read_from_prose_only() {
        let text = "[a](x.md) `[b](y.md)`\n```\n[c](z.md)\n```\n[d](<sp ace.md>) <!-- [e](e.md) -->\n[f]: ref.md\n[g](p_(q).md)\n";
        let all: Vec<String> = prose(text).iter().flat_map(|l| link_targets(l)).collect();
        assert_eq!(all, ["x.md", "sp ace.md", "ref.md", "p_(q).md"]);
    }

    #[test]
    fn anchors_number_repeats_and_skip_code() {
        let a = anchors("# One\n## `two_x` [three](t.md)\n```\n# no\n```\n## One\n");
        assert_eq!(a, paths(&["one", "one-1", "two_x-three"]));
    }

    fn links(files: &[&str], docs: &[Doc]) -> Vec<String> {
        let opts = Opts { mode: Mode::Check, repo: PathBuf::from("/r"), wad: PathBuf::from("/r"), base: None };
        let f = paths(files);
        let mut found = Vec::new();
        check_links(&opts, docs, &f, &f, &mut found);
        found
    }

    #[test]
    fn a_broken_link_or_anchor_is_a_finding() {
        let files = ["docs/a.md", "docs/b.md", "src/x.rs"];
        let ok = doc("docs/a.md", "[b](b.md#head) [x](../src/x.rs#L4) [s](/src/x.rs) [w](https://x.y/z) [m](mailto:a@b)\n");
        let b = doc("docs/b.md", "# Head\n");
        assert_eq!(links(&files, &[ok, b]), Vec::<String>::new());
        let bad = doc("docs/a.md", "[b](c.md)\n[h](b.md#nope)\n[o](../../x)\n");
        let b = doc("docs/b.md", "# Head\n");
        assert_eq!(links(&files, &[bad, b]).len(), 3);
    }

    #[test]
    fn a_link_to_this_workspace_on_github_must_name_its_file() {
        let d = doc("a.md", "[g](https://github.com/Mercenaries-Fan-Build/mercs2-wad-simulator/blob/main/gone.md)\n");
        assert_eq!(links(&["a.md"], &[d]).len(), 1);
    }

    #[test]
    fn crate_paths_are_files_not_globs_or_prose() {
        let line = "see `crates/a/src/b.rs:12`, tools/wad_simulator/crates/c/Cargo.toml. crates/*/x.rs crates/<n>/y.rs \
                    crates/d/src mycrates/e.rs other/crates/f.rs";
        assert_eq!(crate_paths(line), ["crates/a/src/b.rs", "crates/c/Cargo.toml"]);
    }

    #[test]
    fn links_back_into_the_notes_are_read() {
        let line = format!("//! [`a`]({NOTES_BLOB}blob/main/docs/a.md#x), {NOTES_BLOB}tree/main/docs/b. {NOTES_BLOB}pull/3");
        assert_eq!(links_back(&line), ["docs/a.md", "docs/b"]);
    }

    #[test]
    fn private_notes_are_findings() {
        let mut found = Vec::new();
        let text = "see `memory/x.md`\nsee memory `y`\nthe game's memory\nindexes `~/.claude/projects/<proj>/memory/`\n\
                    see [[a-note]], read [[a0]] and `[[b-c]]`\n\
                    the memory/heap split, `Base/Memory/a-b.h`, `memory/a-note`\n";
        check_private(&[doc("a.md", text)], &mut found);
        assert_eq!(found.len(), 4, "{found:?}");
    }

    #[test]
    fn source_flags_reads_literals_and_clap() {
        let src = r##"
            match a { "--one" => 1, "--two-2" => 2, "-- no" => 3 }
            #[arg(long, value_name = "X")]
            /// about
            pub three_x: String,
            #[arg(short = 'o', long = "four")]
            out: String,
            #[arg(value_name = "P")]
            path: String,
        "##;
        assert_eq!(source_flags(src), paths(&["--one", "--two-2", "--three-x", "--four"]));
    }

    #[test]
    fn doc_flags_skips_cargo_s_own() {
        let t = "`--one` and --two.\ncargo run --release -p x -- --three\n| --- | --- |\na--b\n";
        assert_eq!(doc_flags(t), paths(&["--one", "--two", "--three"]));
    }

    #[test]
    fn a_generated_section_is_replaced_and_an_unknown_one_refused() {
        let d = doc("a.md", "x\n<!-- generated:nope -->\n<!-- /generated -->\n");
        assert!(generated(&d, Path::new("/")).unwrap_err().contains("nope"));
    }

    /// A repository with a document covering `src/a.rs`, one commit on `main` and a branch.
    fn repo() -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("xtask-docs-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let dir = dir.canonicalize().unwrap();
        git(&dir, &["init", "-q", "-b", "main"]).unwrap();
        put(&dir, "docs.md", "---\ncovers: [src/a.rs]\n---\n# D\n");
        put(&dir, "src/a.rs", "1");
        commit(&dir, "base");
        git(&dir, &["checkout", "-q", "-b", "work"]).unwrap();
        dir
    }

    fn put(dir: &Path, f: &str, text: &str) {
        std::fs::write(dir.join(f), text).unwrap();
    }

    fn commit(dir: &Path, message: &str) {
        git(dir, &["add", "."]).unwrap();
        let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"];
        git(dir, &[&who[..], &["commit", "-q", "-m", message]].concat()).unwrap();
    }

    fn covered(dir: &Path) -> Vec<String> {
        let opts = Opts { mode: Mode::Check, repo: dir.into(), wad: dir.into(), base: Some("main".into()) };
        let docs = docs(dir, &files(dir).unwrap()).unwrap();
        let mut found = Vec::new();
        check_covered_changes(&opts, &docs, "main", &mut found).unwrap();
        found
    }

    #[test]
    fn a_covered_change_needs_the_document_or_a_reasoned_trailer() {
        let dir = repo();
        assert_eq!(covered(&dir), Vec::<String>::new(), "nothing changed");
        put(&dir, "src/a.rs", "2");
        commit(&dir, "a: change");
        assert_eq!(covered(&dir).len(), 1);
        put(&dir, "src/c.rs", "x");
        commit(&dir, "c: new\n\nDocs-checked: docs.md");
        assert_eq!(covered(&dir).len(), 2, "a trailer with no reason is itself a finding");
        std::fs::remove_dir_all(&dir).unwrap();

        let dir = repo();
        put(&dir, "src/a.rs", "2");
        commit(&dir, "a: change\n\nDocs-checked: docs.md: a constant was renamed");
        assert_eq!(covered(&dir), Vec::<String>::new());
        std::fs::remove_dir_all(&dir).unwrap();

        let dir = repo();
        put(&dir, "src/a.rs", "2");
        commit(&dir, "a: change");
        put(&dir, "docs.md", "---\ncovers: [src/a.rs]\n---\n# D2\n");
        commit(&dir, "docs: follow");
        assert_eq!(covered(&dir), Vec::<String>::new());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An attribution line that is not `key: value` ends the message, so git itself sees no trailer
    /// block; the line is read wherever it stands.
    #[test]
    fn the_trailer_is_read_above_an_attribution_line() {
        for message in [
            "a: change\n\nDocs-checked: docs.md: a constant was renamed\n123+x@users.noreply.example",
            "a: change\n\nDocs-checked: docs.md: a constant was renamed\n\n123+x@users.noreply.example",
        ] {
            let dir = repo();
            put(&dir, "src/a.rs", "2");
            commit(&dir, message);
            assert_eq!(covered(&dir), Vec::<String>::new(), "{message}");
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn a_vendored_document_is_not_read() {
        let dir = repo();
        put(&dir, ".gitattributes", "src/** linguist-vendored\nf.md -linguist-documentation\n");
        put(&dir, "src/v.md", "[x](gone.md)\n");
        put(&dir, "f.md", "[x](gone.md)\n");
        commit(&dir, "vendored");
        let paths: Vec<String> = docs(&dir, &files(&dir).unwrap()).unwrap().into_iter().map(|d| d.path).collect();
        assert_eq!(paths, ["docs.md"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A rename of the covered file is a change of it, and leaves an entry naming nothing.
    #[test]
    fn renaming_a_covered_file_is_caught_twice() {
        let dir = repo();
        std::fs::rename(dir.join("src/a.rs"), dir.join("src/b.rs")).unwrap();
        commit(&dir, "a: rename");
        assert_eq!(covered(&dir).len(), 1);
        let opts = Opts { mode: Mode::Check, repo: dir.clone(), wad: dir.clone(), base: None };
        let f = files(&dir).unwrap();
        let mut found = Vec::new();
        check_covers_exist(&opts, &docs(&dir, &f).unwrap(), &f, &f, &mut found);
        assert_eq!(found.len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
