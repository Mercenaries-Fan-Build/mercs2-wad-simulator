//! The port index: every place the game crates' Rust names an exe address, so a system's packet can
//! say which of the exe's functions the port cites, reports as unported, or stands in for.
//!
//! `exemap port-index` scans the `.rs` files of every crate that `data/port_crates.tsv` marks `game`
//! (a crate directory that the file does not list is an error, so a new crate is classified before it
//! is counted). An address is any of these spellings, any case: `0x54AEB0`, `0x0054_AEB0`,
//! `0x54_AEB0`, `FUN_0054aeb0` (also `DAT_`, `LAB_`, `SUB_`): five to eight hex digits once the
//! underscores are taken out. Only addresses inside a section of the image count; every other
//! number (a hash, a mask, a size) is not an address.
//!
//! Each site gets one kind:
//! * `unported`: inside the arguments of a call whose name starts with `unported`, or in a string
//!   that holds `[unported]`;
//! * `stand-in`: in a comment block or string that holds `STAND-IN`, the address the block opens with (the
//!   code's convention for the exe function an item is: "`0x5873E0`. STAND-IN: …") and the addresses in each
//!   sentence that holds `STAND-IN` (a sentence ends at a `.` followed by white space); the block's other
//!   addresses stay `cites` (or `code` in a string). A STAND-IN sentence that names a helper still labels it;
//! * `cites`: in a comment (a doc comment names the item it documents, a plain comment the item it
//!   sits in);
//! * `code`: a literal or string in the code itself (a table of exe addresses, an error message).
//!
//! Each address is also classed against the image's Ghidra functions export: `function` (a function
//! starts there), `inside` (an address inside a function's body: the function's start is given) or
//! `data`.

use std::collections::BTreeMap;
use std::path::Path;

use crate::annotate::FunctionsFile;
use crate::Error;

/// The crate roles of `data/port_crates.tsv`.
pub const PORT_CRATES: &str = include_str!("../data/port_crates.tsv");

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Cites,
    Code,
    StandIn,
    Unported,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Cites => "cites",
            Kind::Code => "code",
            Kind::StandIn => "stand-in",
            Kind::Unported => "unported",
        }
    }
}

/// One address met in one source file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    pub va: u32,
    pub kind: Kind,
    /// 1-based line of the address token.
    pub line: usize,
    /// The item the site documents or sits in (`Type::method`), empty at the top of a file.
    pub item: String,
}

/// Every crate directory's role: `game` crates are scanned, `tooling` crates are not.
pub fn parse_roles(text: &str) -> Result<BTreeMap<String, bool>, Error> {
    let mut out = BTreeMap::new();
    for (i, line) in text.lines().enumerate() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        let cells: Vec<&str> = line.split('\t').collect();
        if i == 0 || cells.first() == Some(&"crate") {
            if cells[..] != ["crate", "role", "why"] {
                return Err(Error::new(format!("port_crates.tsv line {}: header is not crate, role, why", i + 1)));
            }
            continue;
        }
        let [name, role, _why] = cells[..] else {
            return Err(Error::new(format!("port_crates.tsv line {}: {} cells, not 3", i + 1, cells.len())));
        };
        let game = match role {
            "game" => true,
            "tooling" => false,
            other => return Err(Error::new(format!("port_crates.tsv line {}: role {other:?} is neither game nor tooling", i + 1))),
        };
        if out.insert(name.to_string(), game).is_some() {
            return Err(Error::new(format!("port_crates.tsv line {}: crate {name} is listed twice", i + 1)));
        }
    }
    Ok(out)
}

/// Every address token in `text` (a comment's or a string's), with its byte offset.
pub fn find_addrs(text: &str) -> Vec<(usize, u32)> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let boundary = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        if boundary {
            if let Some((len, va)) = addr_at(&b[i..]) {
                out.push((i, va));
                i += len;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// An address token at the start of `b`: its length and value.
fn addr_at(b: &[u8]) -> Option<(usize, u32)> {
    let prefix = if b.len() >= 2 && b[0] == b'0' && (b[1] == b'x' || b[1] == b'X') {
        2
    } else if b.len() >= 4 && [&b"FUN_"[..], b"DAT_", b"LAB_", b"SUB_"].iter().any(|p| b[..4].eq_ignore_ascii_case(p)) {
        4
    } else {
        return None;
    };
    let mut end = prefix;
    let mut digits = String::new();
    while end < b.len() && (b[end].is_ascii_hexdigit() || (b[end] == b'_' && prefix == 2)) {
        if b[end] != b'_' {
            digits.push(b[end] as char);
        }
        end += 1;
    }
    // The token must end there: `0x5511C0u32` is a number, `0x12g` is not an address.
    if end < b.len() && (b[end].is_ascii_alphanumeric() || b[end] == b'_') {
        let suffix_start = end;
        let rest: String = b[suffix_start..].iter().take_while(|c| c.is_ascii_alphanumeric()).map(|&c| c as char).collect();
        if !["u32", "u64", "usize", "i32", "i64"].contains(&rest.as_str()) {
            return None;
        }
    }
    if !(5..=8).contains(&digits.len()) || b[prefix] == b'_' {
        return None;
    }
    Some((end, u32::from_str_radix(&digits, 16).ok()?))
}

/// A comment or doc block being gathered, flushed when code resumes.
struct Block {
    doc: bool,
    text: String,
    /// (line, va, byte offset in `text`) of each address in it.
    addrs: Vec<(usize, u32, usize)>,
}

/// The byte spans of `text` whose addresses are `stand-in`: when `text` holds `STAND-IN`, the first
/// character after the comment markers (where an address the block opens with starts), and each sentence
/// that holds `STAND-IN`. A sentence ends at a `.` followed by white space or the end of the text.
fn stand_in_spans(text: &str) -> Vec<(usize, usize)> {
    let b = text.as_bytes();
    let ends_at = |q: usize| b[q] == b'.' && b.get(q + 1).is_none_or(|n| n.is_ascii_whitespace());
    let mut spans: Vec<(usize, usize)> = text
        .match_indices("STAND-IN")
        .map(|(p, m)| {
            let start = (0..p).rev().find(|&q| ends_at(q)).map_or(0, |q| q + 1);
            let end = (p + m.len()..b.len()).find(|&q| ends_at(q)).map_or(b.len(), |q| q + 1);
            (start, end)
        })
        .collect();
    if !spans.is_empty() {
        if let Some(lead) = b.iter().position(|c| !matches!(c, b'/' | b'!' | b'*' | b'`' | b'"' | b' ' | b'\t' | b'\r' | b'\n')) {
            spans.push((lead, lead + 1));
        }
    }
    spans
}

/// `stand-in` for an address at `off` in a STAND-IN sentence of `text`, else `other`.
fn kind_at(spans: &[(usize, usize)], off: usize, other: Kind) -> Kind {
    if spans.iter().any(|&(s, e)| (s..e).contains(&off)) {
        Kind::StandIn
    } else {
        other
    }
}

/// One open `(`, `[` or `{`, with what opened it.
struct Open {
    delim: u8,
    /// The identifier just before a `(` (the called name), else empty.
    callee: String,
    /// The item a `{` opens (fn, impl, mod…), else empty.
    item: String,
}

const ITEM_KEYWORDS: [&str; 10] = ["fn", "struct", "enum", "trait", "mod", "type", "const", "static", "union", "macro_rules"];

/// Scan one Rust source for address sites.
pub fn scan_source(text: &str) -> Vec<Site> {
    let b = text.as_bytes();
    let mut sites = Vec::new();
    let mut line = 1usize;
    let mut i = 0usize;
    let mut stack: Vec<Open> = Vec::new();
    let mut last_ident = String::new();
    let mut prev_ident = String::new();
    // The item whose body the next `{` opens.
    let mut pending_item = String::new();
    // Gathering the name of an `impl … {` header: the idents met at angle depth 0.
    let mut impl_idents: Option<Vec<String>> = None;
    let mut angle = 0i32;
    // A doc block waiting for the item it documents.
    let mut waiting_doc: Option<Block> = None;
    let mut block: Option<Block> = None;

    let path = |stack: &[Open]| stack.iter().filter(|o| !o.item.is_empty()).map(|o| o.item.as_str()).collect::<Vec<_>>().join("::");
    let in_call = |stack: &[Open]| stack.iter().any(|o| o.callee.starts_with("unported"));
    // A `const`/`static` whose name starts with UNPORTED (a list of unported exe functions), and the
    // depth its `;` closes at.
    let mut unported_const: Option<usize> = None;
    macro_rules! in_unported {
        ($stack:expr) => {
            in_call($stack) || unported_const.is_some()
        };
    }

    // Emit a finished comment block: a doc block waits for its item, a plain block cites where it sits.
    macro_rules! flush_block {
        () => {
            if let Some(bl) = block.take() {
                if bl.doc {
                    if !bl.addrs.is_empty() {
                        match waiting_doc.as_mut() {
                            Some(w) => {
                                let shift = w.text.len();
                                w.text.push_str(&bl.text);
                                w.addrs.extend(bl.addrs.into_iter().map(|(l, va, off)| (l, va, off + shift)));
                            }
                            None => waiting_doc = Some(bl),
                        }
                    }
                } else {
                    let spans = stand_in_spans(&bl.text);
                    let item = path(&stack);
                    for (l, va, off) in bl.addrs {
                        sites.push(Site { va, kind: kind_at(&spans, off, Kind::Cites), line: l, item: item.clone() });
                    }
                }
            }
        };
    }
    // The documented item is known (or the doc block is inner): emit the waiting doc sites.
    let emit_doc = |w: Block, item: String, sites: &mut Vec<Site>| {
        let spans = stand_in_spans(&w.text);
        for (l, va, off) in w.addrs {
            sites.push(Site { va, kind: kind_at(&spans, off, Kind::Cites), line: l, item: item.clone() });
        }
    };

    while i < b.len() {
        let c = b[i];
        // Comments.
        if c == b'/' && b.get(i + 1) == Some(&b'/') {
            let end = text[i..].find('\n').map(|e| i + e).unwrap_or(b.len());
            let body = &text[i..end];
            let doc = (body.starts_with("///") && !body.starts_with("////")) || body.starts_with("//!");
            let inner = body.starts_with("//!");
            if block.as_ref().is_some_and(|bl| bl.doc != doc) {
                flush_block!();
            }
            let bl = block.get_or_insert(Block { doc, text: String::new(), addrs: Vec::new() });
            let base = bl.text.len();
            bl.text.push_str(body);
            bl.text.push('\n');
            for (off, va) in find_addrs(body) {
                bl.addrs.push((line, va, base + off));
            }
            if inner {
                // An inner doc documents the item it sits in.
                let bl = block.take().expect("just inserted");
                let item = path(&stack);
                emit_doc(bl, item, &mut sites);
            }
            i = end;
            continue;
        }
        if c == b'/' && b.get(i + 1) == Some(&b'*') {
            let doc = (b.get(i + 2) == Some(&b'*') && b.get(i + 3) != Some(&b'/')) || b.get(i + 2) == Some(&b'!');
            let start_line = line;
            let mut depth = 0;
            let mut j = i;
            while j < b.len() {
                if b[j] == b'/' && b.get(j + 1) == Some(&b'*') {
                    depth += 1;
                    j += 2;
                } else if b[j] == b'*' && b.get(j + 1) == Some(&b'/') {
                    depth -= 1;
                    j += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    j += 1;
                }
            }
            let body = &text[i..j.min(b.len())];
            flush_block!();
            let mut bl = Block { doc, text: body.to_string(), addrs: Vec::new() };
            for (off, va) in find_addrs(body) {
                bl.addrs.push((start_line + body[..off].matches('\n').count(), va, off));
            }
            line += body.matches('\n').count();
            block = Some(bl);
            flush_block!();
            i = j;
            continue;
        }
        if c == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Code resumes: a plain comment block ends here; a doc block keeps waiting for its item.
        flush_block!();

        // Strings: "…", r#"…"#, b"…", br"…".
        let raw_start = if c == b'r' && matches!(b.get(i + 1), Some(b'"') | Some(b'#')) {
            Some(i + 1)
        } else if c == b'b' && b.get(i + 1) == Some(&b'r') && matches!(b.get(i + 2), Some(b'"') | Some(b'#')) {
            Some(i + 2)
        } else {
            None
        };
        let plain_start = if c == b'"' {
            Some(i)
        } else if c == b'b' && b.get(i + 1) == Some(&b'"') {
            Some(i + 1)
        } else {
            None
        };
        let string_end = if let Some(s) = raw_start {
            let hashes = b[s..].iter().take_while(|&&h| h == b'#').count();
            if b.get(s + hashes) == Some(&b'"') {
                let close: String = std::iter::once('"').chain(std::iter::repeat_n('#', hashes)).collect();
                let body_start = s + hashes + 1;
                Some(text[body_start..].find(&close).map(|e| body_start + e + close.len()).unwrap_or(b.len()))
            } else {
                None
            }
        } else if let Some(s) = plain_start {
            let mut j = s + 1;
            while j < b.len() && b[j] != b'"' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            Some((j + 1).min(b.len()))
        } else {
            None
        };
        if let Some(end) = string_end {
            let body = &text[i..end];
            let unported = body.contains("[unported]") || in_unported!(&stack);
            let spans = stand_in_spans(body);
            let item = path(&stack);
            for (off, va) in find_addrs(body) {
                let kind = if unported { Kind::Unported } else { kind_at(&spans, off, Kind::Code) };
                sites.push(Site { va, kind, line: line + body[..off].matches('\n').count(), item: item.clone() });
            }
            line += body.matches('\n').count();
            i = end;
            last_ident.clear();
            continue;
        }
        // Char literals and lifetimes.
        if c == b'\'' {
            if b.get(i + 1) == Some(&b'\\') {
                let mut j = i + 2;
                while j < b.len() && b[j] != b'\'' {
                    j += 1;
                }
                i = j + 1;
            } else if b.get(i + 2) == Some(&b'\'') {
                i += 3;
            } else if let Some(ch) = text[i + 1..].chars().next().filter(|ch| !ch.is_ascii()) {
                // A non-ASCII char literal: 'é'.
                i += 1 + ch.len_utf8() + 1;
            } else {
                i += 1; // a lifetime's quote
            }
            last_ident.clear();
            continue;
        }
        // Identifiers and keywords.
        if c.is_ascii_alphabetic() || c == b'_' {
            let mut j = i;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
                j += 1;
            }
            let ident = &text[i..j];
            if let Some((_, va)) = addr_at(&b[i..j]).filter(|(len, _)| *len == j - i) {
                let kind = if in_unported!(&stack) { Kind::Unported } else { Kind::Code };
                sites.push(Site { va, kind, line, item: path(&stack) });
            }
            if let Some(ids) = impl_idents.as_mut() {
                if angle == 0 {
                    ids.push(ident.to_string());
                }
            } else if ident == "impl" && pending_item.is_empty() {
                // An `impl` block's header (not `-> impl Trait` or `x: impl Fn()` in a signature).
                impl_idents = Some(Vec::new());
                angle = 0;
            } else if ITEM_KEYWORDS.contains(&prev_ident.as_str()) && !ITEM_KEYWORDS.contains(&ident) {
                // `fn name`, `struct Name`, … (not `const fn`).
                if prev_ident != "const" && prev_ident != "static" && prev_ident != "type" {
                    pending_item = ident.to_string();
                } else if prev_ident != "type" && ident.to_ascii_lowercase().starts_with("unported") {
                    unported_const = Some(stack.len());
                }
                if let Some(w) = waiting_doc.take() {
                    let p = path(&stack);
                    emit_doc(w, if p.is_empty() { ident.to_string() } else { format!("{p}::{ident}") }, &mut sites);
                }
            } else if waiting_doc.is_some()
                && !ITEM_KEYWORDS.contains(&ident)
                && !["pub", "crate", "super", "in", "async", "unsafe", "extern", "self"].contains(&ident)
            {
                // A documented field or variant: its name.
                let w = waiting_doc.take().expect("checked");
                let p = path(&stack);
                emit_doc(w, if p.is_empty() { ident.to_string() } else { format!("{p}::{ident}") }, &mut sites);
            }
            prev_ident = ident.to_string();
            last_ident = ident.to_string();
            i = j;
            continue;
        }
        // Numbers.
        if c.is_ascii_digit() {
            let mut j = i;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
                j += 1;
            }
            if let Some((_, va)) = addr_at(&b[i..j]) {
                let kind = if in_unported!(&stack) { Kind::Unported } else { Kind::Code };
                sites.push(Site { va, kind, line, item: path(&stack) });
            }
            i = j;
            last_ident.clear();
            prev_ident.clear();
            continue;
        }
        // Attributes `#[…]` and `#![…]` neither name nor end an item: skip them whole.
        if c == b'#' && matches!(b.get(i + 1), Some(b'[') | Some(b'!')) {
            let mut depth = 0;
            let mut j = i + 1;
            while j < b.len() {
                match b[j] {
                    b'[' => depth += 1,
                    b']' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    b'\n' => line += 1,
                    _ => {}
                }
                j += 1;
            }
            i = j + 1;
            continue;
        }
        match c {
            b'<' if impl_idents.is_some() => angle += 1,
            b'>' if impl_idents.is_some() && b.get(i.wrapping_sub(1)) != Some(&b'-') => angle -= 1,
            b'(' | b'[' => stack.push(Open { delim: c, callee: if c == b'(' { last_ident.clone() } else { String::new() }, item: String::new() }),
            b'{' => {
                let item = if let Some(ids) = impl_idents.take() {
                    match ids.iter().position(|s| s == "for") {
                        Some(p) => ids.get(p + 1).cloned().unwrap_or_default(),
                        None => ids.first().cloned().unwrap_or_default(),
                    }
                } else {
                    std::mem::take(&mut pending_item)
                };
                stack.push(Open { delim: c, callee: String::new(), item });
            }
            b')' | b']' | b'}' => {
                let want = match c {
                    b')' => b'(',
                    b']' => b'[',
                    _ => b'{',
                };
                // Unbalanced input (a macro's tokens) pops back to the matching opener.
                if let Some(p) = stack.iter().rposition(|o| o.delim == want) {
                    stack.truncate(p);
                }
            }
            b';' => {
                if unported_const == Some(stack.len()) {
                    unported_const = None;
                }
                pending_item.clear();
                impl_idents = None;
                if let Some(w) = waiting_doc.take() {
                    // A doc block before a statement with no item name: it cites where it sits.
                    emit_doc(w, path(&stack), &mut sites);
                }
            }
            _ => {}
        }
        if c != b'!' {
            last_ident.clear();
        }
        if !matches!(c, b'!' | b'<' | b'>' | b':') {
            prev_ident.clear();
        }
        i += 1;
    }
    flush_block!();
    if let Some(w) = waiting_doc.take() {
        emit_doc(w, path(&stack), &mut sites);
    }
    sites.sort_by_key(|s| (s.line, s.va));
    sites
}

/// How an address relates to the image's functions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Function,
    /// Inside the body of the function starting at this VA.
    Inside(u32),
    Data,
}

/// The image's functions as sorted (start, end) spans.
pub struct FunctionSpans(Vec<(u32, u32)>);

impl FunctionSpans {
    pub fn new(file: &FunctionsFile) -> FunctionSpans {
        let mut v: Vec<(u32, u32)> = file.functions.iter().map(|f| (f.va, f.va.saturating_add(f.size.max(1)))).collect();
        v.sort();
        FunctionSpans(v)
    }

    pub fn class(&self, va: u32) -> Class {
        match self.0.binary_search_by_key(&va, |s| s.0) {
            Ok(_) => Class::Function,
            Err(0) => Class::Data,
            Err(p) => {
                let (start, end) = self.0[p - 1];
                if va < end {
                    Class::Inside(start)
                } else {
                    Class::Data
                }
            }
        }
    }
}

/// One row of the port index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub va: u32,
    pub class: Class,
    pub kind: Kind,
    pub krate: String,
    /// `<path under the crates dir>:<line>`.
    pub site: String,
    pub item: String,
}

/// What a scan covered.
pub struct Index {
    pub rows: Vec<Row>,
    pub crates: Vec<String>,
    pub files: usize,
}

fn rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> Result<(), Error> {
    let entries = std::fs::read_dir(dir).map_err(|e| Error::new(format!("cannot list {}: {e}", dir.display())))?;
    let mut list: Vec<_> = entries
        .map(|e| e.map(|e| e.path()).map_err(|e| Error::new(format!("cannot list {}: {e}", dir.display()))))
        .collect::<Result<_, _>>()?;
    list.sort();
    for p in list {
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n == "target") {
                continue;
            }
            rs_files(&p, out)?;
        } else if p.extension().is_some_and(|e| e == "rs") {
            out.push(p);
        }
    }
    Ok(())
}

/// Scan every `game` crate under `crates_dir`; `in_image` says whether an address lies in a section.
pub fn index(crates_dir: &Path, roles: &BTreeMap<String, bool>, spans: &FunctionSpans, in_image: &dyn Fn(u32) -> bool) -> Result<Index, Error> {
    let entries = std::fs::read_dir(crates_dir).map_err(|e| Error::new(format!("cannot list {}: {e}", crates_dir.display())))?;
    let mut dirs: Vec<String> = Vec::new();
    for e in entries {
        let e = e.map_err(|e| Error::new(format!("cannot list {}: {e}", crates_dir.display())))?;
        if e.path().join("Cargo.toml").is_file() {
            dirs.push(e.file_name().to_string_lossy().into_owned());
        }
    }
    dirs.sort();
    let unknown: Vec<&str> = dirs.iter().filter(|d| !roles.contains_key(*d)).map(String::as_str).collect();
    if !unknown.is_empty() {
        return Err(Error::new(format!(
            "crates not in data/port_crates.tsv (mark each game or tooling): {}",
            unknown.join(", ")
        )));
    }
    let missing: Vec<&str> = roles.keys().filter(|k| !dirs.contains(k)).map(String::as_str).collect();
    if !missing.is_empty() {
        return Err(Error::new(format!(
            "data/port_crates.tsv lists crates that {} does not hold: {}",
            crates_dir.display(),
            missing.join(", ")
        )));
    }
    let mut rows = Vec::new();
    let mut crates = Vec::new();
    let mut files = 0;
    for d in dirs.iter().filter(|d| roles[*d]) {
        crates.push(d.clone());
        let mut list = Vec::new();
        rs_files(&crates_dir.join(d), &mut list)?;
        for f in list {
            let text = std::fs::read_to_string(&f).map_err(|e| Error::new(format!("cannot read {}: {e}", f.display())))?;
            files += 1;
            let rel = f.strip_prefix(crates_dir).expect("listed under crates_dir").to_string_lossy().replace('\\', "/");
            for s in scan_source(&text) {
                if !in_image(s.va) {
                    continue;
                }
                rows.push(Row { va: s.va, class: spans.class(s.va), kind: s.kind, krate: d.clone(), site: format!("{rel}:{}", s.line), item: s.item });
            }
        }
    }
    rows.sort_by(|a, b| (a.va, &a.site).cmp(&(b.va, &b.site)));
    Ok(Index { rows, crates, files })
}

/// The TSV: a `#` line naming the scan, the header, one row per site.
pub fn to_tsv(ix: &Index, image_id: &str, crates_dir: &Path) -> String {
    let mut s = format!("# port-index image={image_id} crates={} game_crates={} files={}\n", crates_dir.display(), ix.crates.len(), ix.files);
    s.push_str("va\tfunction\tclass\tkind\tcrate\tsite\titem\n");
    for r in &ix.rows {
        let (function, class) = match r.class {
            Class::Function => (format!("0x{:08x}", r.va), "function"),
            Class::Inside(f) => (format!("0x{f:08x}"), "inside"),
            Class::Data => ("-".to_string(), "data"),
        };
        s.push_str(&format!("0x{:08x}\t{function}\t{class}\t{}\t{}\t{}\t{}\n", r.va, r.kind.as_str(), r.krate, r.site, r.item));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vas(text: &str) -> Vec<u32> {
        find_addrs(text).into_iter().map(|(_, v)| v).collect()
    }

    #[test]
    fn every_spelling() {
        assert_eq!(vas("`0x54AEB0` 0x0054_AEB0 0x54_aeb0 FUN_0054aeb0 fun_0054AEB0 DAT_00dfdb5c"), [0x54AEB0, 0x54AEB0, 0x54AEB0, 0x54AEB0, 0x54AEB0, 0xDFDB5C]);
        // Too short, too long, glued to a word, a format placeholder.
        assert!(vas("0x1234 0x123456789 x0x54AEB0 0x{:08X} 0x54AEB0g").is_empty());
        assert_eq!(vas("0x4B34F5..0x4B3590"), [0x4B34F5, 0x4B3590]);
    }

    #[test]
    fn kinds_and_items() {
        let src = r#"
/// `0x5511C0`: TurretAttack.
pub fn seated_fight() {
    // `0x562720`: the same thing
    world.unported("his call", 0x56_2797);
    println!("[unported] 0x55BFD0: the slot");
    let t = [0x548FC0, 0xCE30_263B, 0x800_0000_0400];
}
impl Mind for Fight {
    /// STAND-IN for 0x548FC0: posts nothing.
    fn run(&self) {}
}
struct S {
    /// field at 0x017BF428
    pub pool: u32,
}
const UNPORTED_SILENT: &[(&str, u32)] = &[("Object.OpenGate", 0x5D_18E0)];
const KNOWN: u32 = 0x5D_18E1;
"#;
        let got: Vec<(u32, Kind, usize, String)> = scan_source(src).into_iter().map(|s| (s.va, s.kind, s.line, s.item)).collect();
        assert_eq!(
            got,
            vec![
                (0x5511C0, Kind::Cites, 2, "seated_fight".into()),
                (0x562720, Kind::Cites, 4, "seated_fight".into()),
                (0x562797, Kind::Unported, 5, "seated_fight".into()),
                (0x55BFD0, Kind::Unported, 6, "seated_fight".into()),
                (0x548FC0, Kind::Code, 7, "seated_fight".into()),
                (0xCE30263B, Kind::Code, 7, "seated_fight".into()),
                (0x548FC0, Kind::StandIn, 10, "Fight::run".into()),
                (0x17BF428, Kind::Cites, 14, "S::pool".into()),
                (0x5D18E0, Kind::Unported, 17, String::new()),
                (0x5D18E1, Kind::Code, 18, String::new()),
            ]
        );
    }

    #[test]
    fn stand_in_labels_only_its_own_sentence() {
        // The shape of game_world.rs's instant_seat_event doc: the block cites helpers, and one sentence,
        // spread over two lines, says which exe function is stood in for.
        let src = r#"
/// The event is posted when the record (`0x5857E0`) has bit 2 (`0x53A23E`), else `0x53A23C`.
/// The entrance is `0x535CC0`'s. **STAND-IN** (row 20): `0x535CC0` is not ported; a vehicle
/// with none is taken as `0x535CC0` answering 0. The seat link writes 0 (`0x534A79`).
fn instant_seat_event() {}
// The rest pitch from `0x401630`. STAND-IN for 0x548FC0: posts nothing.
fn rest() { log("STAND-IN 0x548FC1 picked. 0x548FC2 is read"); }
/// `0x5873E0`. STAND-IN: the arc is not tested.
/// The weapon is read by `0x585840`.
fn arc() {}
"#;
        let mut got: Vec<(usize, u32, Kind)> = scan_source(src).into_iter().map(|s| (s.line, s.va, s.kind)).collect();
        got.sort();
        let got: Vec<(u32, Kind)> = got.into_iter().map(|(_, va, k)| (va, k)).collect();
        assert_eq!(
            got,
            vec![
                (0x53A23C, Kind::Cites),
                (0x53A23E, Kind::Cites),
                (0x5857E0, Kind::Cites),
                (0x535CC0, Kind::Cites),
                (0x535CC0, Kind::StandIn),
                (0x534A79, Kind::Cites),
                (0x535CC0, Kind::StandIn),
                (0x401630, Kind::Cites),
                (0x548FC0, Kind::StandIn),
                (0x548FC1, Kind::StandIn),
                (0x548FC2, Kind::Code),
                (0x5873E0, Kind::StandIn),
                (0x585840, Kind::Cites),
            ]
        );
    }

    #[test]
    fn strings_chars_and_block_comments() {
        let src = "fn a() { let c = '\"'; let l: &'static str = r#\"0x00431760 \"quoted\"\"#; }\n/* 0x5D0650\n 0x5D0651 */\nfn b() { let x = b'{'; }\n";
        let got: Vec<(u32, Kind, usize, String)> = scan_source(src).into_iter().map(|s| (s.va, s.kind, s.line, s.item)).collect();
        assert_eq!(
            got,
            vec![(0x431760, Kind::Code, 1, "a".into()), (0x5D0650, Kind::Cites, 2, String::new()), (0x5D0651, Kind::Cites, 3, String::new())]
        );
    }

    #[test]
    fn classes() {
        let file = FunctionsFile {
            image_id: "pc-v10".into(),
            program_sha256: String::new(),
            functions: vec![
                crate::annotate::Function { va: 0x562720, name: "a".into(), name_source: "x".into(), thunk: false, size: 0x200 },
                crate::annotate::Function { va: 0x5511C0, name: "b".into(), name_source: "x".into(), thunk: false, size: 0x10 },
            ],
        };
        let s = FunctionSpans::new(&file);
        assert_eq!(s.class(0x5511C0), Class::Function);
        assert_eq!(s.class(0x562797), Class::Inside(0x562720));
        assert_eq!(s.class(0x5511D0), Class::Data);
        assert_eq!(s.class(0x400000), Class::Data);
    }

    #[test]
    fn roles_file_parses_and_lists_every_role() {
        let r = parse_roles(PORT_CRATES).expect("port_crates.tsv parses");
        assert_eq!(r.get("mercs2_ai"), Some(&true));
        assert_eq!(r.get("mercs2_probe"), Some(&false));
        assert!(parse_roles("crate\trole\twhy\nx\tmaybe\tno\n").is_err());
    }
}
