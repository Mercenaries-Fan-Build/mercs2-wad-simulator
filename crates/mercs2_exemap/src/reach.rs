//! The reach map of an image: which functions the shipped game can ever run, found by a static walk
//! over the Ghidra export, independent of how far a play session got.
//!
//! Roots: the PE entry point, and every native function a shipped script looks up and resolves
//! (`lua/links/<corpus>--<image>.tsv`, status `resolved`).
//!
//! Edges, from a reached function that sits in `.text`:
//! - a direct call (`0x…` callee) and a Ghidra thunk's target;
//! - a call to an import (`ext:DLL!name` callee), which runs the in-image thunk whose target is that import;
//! - a call through an address (`*0x…`) that is a vtable slot (`<image>.rtti.tsv`: vtable + 4 * slot)
//!   or a slot of a name table (`<image>.tables.tsv`: record + offset);
//! - a slot thunk's native bodies (`<image>.slot_census.tsv`, the `native 0x…` cells);
//! - every slot of a vtable that the function refers to. "Refers to" is read from the function's
//!   decomp: the token `Class::vftable` (Ghidra's name for a vtable address it found a class for), or
//!   `vftable_<8 hex digits>`, where `Class` is the `class` column of the rtti export. A class with
//!   several vtables makes all of them live. A function with no decomp (`decomp_error`) shows no such
//!   reference: [`Outcome::no_decomp_reached`] counts them.
//!
//! A function outside `.text` and an address with no function are read from a memory dump
//! ([`walk_with`], `mercs2_probe dump-disasm`: it folds SecuROM's `push ret; jmp X` idiom into calls and
//! follows `jmp [slot]`); the calls it lists are edges (`body 0x…`).
//!
//! SecuROM relocated game code into its own blocks (`Stext`, `.securom`, …; `docs/securom_splice_map.md`),
//! reached by a `JMP [slot]` from `.text`; those bodies are walked like any other function, whatever their
//! block. No block is a stop, SecuROM's own entry included.
//!
//! Classes: [`Class::Reached`] (with the root and the edge kind that first reached it, breadth-first
//! from the roots in order), [`Class::AddressTaken`] (not reached; its address sits in a vtable slot,
//! a name table or the luareg table: unknown, not dead) and [`Class::Unreferenced`].

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::Path;

use serde::Deserialize;

use crate::Error;

/// A vtable an exe function refers to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VtableRef {
    /// `Class::vftable`.
    Class(String),
    /// `vftable_<address>`.
    Addr(u32),
}

/// One function of the export, with what the walk reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Function {
    pub va: u32,
    pub name: String,
    pub block: String,
    pub size: u32,
    pub thunk_target: Option<u32>,
    /// A thunk whose target is an import (`ext:DLL!name`): that token.
    pub thunk_import: Option<String>,
    /// Imports called (`ext:` tokens).
    pub imports: Vec<String>,
    /// Direct callees (`0x…` tokens).
    pub callees: Vec<u32>,
    /// Addresses called through (`*0x…` tokens).
    pub indirect: Vec<u32>,
    /// `?` and `*stack:` tokens.
    pub unresolved: u32,
    pub vtable_refs: Vec<VtableRef>,
    pub callers: Vec<u32>,
    pub no_decomp: bool,
}

#[derive(Deserialize)]
struct CallerRec {
    function: Option<String>,
}

#[derive(Deserialize)]
struct Record {
    kind: String,
    va: Option<String>,
    name: Option<String>,
    block: Option<String>,
    size: Option<u32>,
    thunk_target: Option<String>,
    callers: Option<Vec<CallerRec>>,
    callees: Option<Vec<String>>,
    decomp: Option<String>,
    decomp_error: Option<String>,
}

fn hex(s: &str) -> Option<u32> {
    u32::from_str_radix(s.strip_prefix("0x")?, 16).ok()
}

/// The vtables a decomp names: `Class::vftable` and `vftable_<8 hex>`.
pub fn vtable_refs(decomp: &str) -> Vec<VtableRef> {
    let ident = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '<' | '>' | '~' | ',' | '*' | ' ');
    let mut out: Vec<VtableRef> = Vec::new();
    let mut at = 0;
    while let Some(i) = decomp[at..].find("vftable") {
        let p = at + i;
        at = p + "vftable".len();
        let before = &decomp[..p];
        if let Some(head) = before.strip_suffix("::") {
            // Walk back over the class token; a space only continues a template argument list.
            let mut start = head.len();
            let mut depth = 0i32;
            for (j, c) in head.char_indices().rev() {
                if c == '>' {
                    depth += 1;
                } else if c == '<' {
                    depth -= 1;
                }
                if !ident(c) || ((c == ' ' || c == ',' || c == '*') && depth <= 0) {
                    break;
                }
                start = j;
            }
            let class = head[start..].to_string();
            if !class.is_empty() && !out.contains(&VtableRef::Class(class.clone())) {
                out.push(VtableRef::Class(class));
            }
        } else if before.ends_with('_') || decomp[at..].starts_with('_') {
            if let Some(rest) = decomp[at..].strip_prefix('_') {
                if rest.len() >= 8 && rest.is_char_boundary(8) {
                    if let Ok(a) = u32::from_str_radix(&rest[..8], 16) {
                        let r = VtableRef::Addr(a);
                        if !out.contains(&r) {
                            out.push(r);
                        }
                    }
                }
            }
        }
    }
    out
}

/// The functions export (`<image>.functions.jsonl`): header and end records are checked for presence,
/// not content (`annotate::read_functions` is the full check).
pub fn parse_functions(text: &str, what: &str) -> Result<BTreeMap<u32, Function>, Error> {
    let mut out = BTreeMap::new();
    let mut ended = false;
    for (i, line) in text.lines().enumerate() {
        let at = |m: String| Error::new(format!("{what} line {}: {m}", i + 1));
        if line.is_empty() {
            return Err(at("empty line".into()));
        }
        let r: Record = serde_json::from_str(line).map_err(|e| at(e.to_string()))?;
        match r.kind.as_str() {
            "end" => ended = true,
            "image" => {}
            "function" => {
                let va = r.va.as_deref().and_then(hex).ok_or_else(|| at("function without a 0x va".into()))?;
                let mut f = Function {
                    va,
                    name: r.name.ok_or_else(|| at("function without a name".into()))?,
                    block: r.block.ok_or_else(|| at("function without a block".into()))?,
                    size: r.size.ok_or_else(|| at("function without a size".into()))?,
                    thunk_target: r.thunk_target.as_deref().and_then(hex),
                    thunk_import: r.thunk_target.as_deref().filter(|t| t.starts_with("ext:")).map(str::to_string),
                    no_decomp: r.decomp.is_none() || r.decomp_error.is_some(),
                    ..Function::default()
                };
                for c in r.callees.ok_or_else(|| at("function without callees".into()))? {
                    if let Some(a) = hex(&c) {
                        f.callees.push(a);
                    } else if let Some(a) = c.strip_prefix('*').and_then(hex) {
                        f.indirect.push(a);
                    } else if c == "?" || c.starts_with("*stack:") {
                        f.unresolved += 1;
                    } else if c.starts_with("ext:") {
                        f.imports.push(c);
                    }
                }
                for c in r.callers.ok_or_else(|| at("function without callers".into()))? {
                    if let Some(a) = c.function.as_deref().and_then(hex) {
                        f.callers.push(a);
                    }
                }
                f.vtable_refs = r.decomp.as_deref().map(vtable_refs).unwrap_or_default();
                if out.insert(va, f).is_some() {
                    return Err(at(format!("function 0x{va:08x} repeats")));
                }
            }
            other => return Err(at(format!("unknown record kind {other:?}"))),
        }
    }
    if !ended {
        return Err(Error::new(format!("{what}: no end record; the export is truncated")));
    }
    Ok(out)
}

/// One vtable of the rtti export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vtable {
    pub addr: u32,
    pub class: String,
    /// (slot index, function)
    pub slots: Vec<(u32, u32)>,
}

fn columns(header: &str, names: &[&str], what: &str) -> Result<Vec<usize>, Error> {
    let cols: Vec<&str> = header.split('\t').collect();
    names
        .iter()
        .map(|n| cols.iter().position(|c| c == n).ok_or_else(|| Error::new(format!("{what}: no column {n:?}"))))
        .collect()
}

fn cell<'a>(c: &[&'a str], i: usize, what: &str, n: usize) -> Result<&'a str, Error> {
    c.get(i).copied().ok_or_else(|| Error::new(format!("{what} line {n}: too few cells")))
}

/// `<image>.rtti.tsv`: one row per vtable slot.
pub fn parse_rtti(text: &str, what: &str) -> Result<BTreeMap<u32, Vtable>, Error> {
    let mut lines = text.lines();
    let header = lines.next().ok_or_else(|| Error::new(format!("{what}: empty")))?;
    let [cc, cv, cs, cf] = columns(header, &["class", "vtable", "slot", "function"], what)?[..] else { unreachable!() };
    let mut out: BTreeMap<u32, Vtable> = BTreeMap::new();
    for (i, l) in lines.enumerate() {
        let n = i + 2;
        let c: Vec<&str> = l.split('\t').collect();
        let bad = |f: &str, v: &str| Error::new(format!("{what} line {n}: {f} {v:?}"));
        let class = cell(&c, cc, what, n)?;
        let (v, s, f) = (cell(&c, cv, what, n)?, cell(&c, cs, what, n)?, cell(&c, cf, what, n)?);
        let addr = hex(v).ok_or_else(|| bad("vtable", v))?;
        let slot: u32 = s.parse().map_err(|_| bad("slot", s))?;
        let func = hex(f).ok_or_else(|| bad("function", f))?;
        let t = out.entry(addr).or_insert_with(|| Vtable { addr, class: class.to_string(), slots: Vec::new() });
        if t.class != class {
            return Err(bad("class (the vtable has another class)", class));
        }
        t.slots.push((slot, func));
    }
    Ok(out)
}

/// `<image>.luareg.tsv`: (rows, the native function of each row).
pub fn parse_luareg(text: &str, what: &str) -> Result<Vec<u32>, Error> {
    let mut lines = text.lines();
    let header = lines.next().ok_or_else(|| Error::new(format!("{what}: empty")))?;
    let [cf] = columns(header, &["function"], what)?[..] else { unreachable!() };
    lines
        .enumerate()
        .map(|(i, l)| {
            let c: Vec<&str> = l.split('\t').collect();
            let v = cell(&c, cf, what, i + 2)?;
            hex(v).ok_or_else(|| Error::new(format!("{what} line {}: function {v:?}", i + 2)))
        })
        .collect()
}

/// A binding lookup of the script links: (lookup name, function), for the rows with status `resolved`;
/// and how many rows the file has.
pub fn parse_links(text: &str, what: &str) -> Result<(usize, Vec<(String, u32)>), Error> {
    let mut lines = text.lines();
    let header = lines.next().ok_or_else(|| Error::new(format!("{what}: empty")))?;
    let [cl, cs, cf] = columns(header, &["lookup", "status", "function"], what)?[..] else { unreachable!() };
    let (mut rows, mut out) = (0, Vec::new());
    for (i, l) in lines.enumerate() {
        let n = i + 2;
        let c: Vec<&str> = l.split('\t').collect();
        rows += 1;
        if cell(&c, cs, what, n)? != "resolved" {
            continue;
        }
        let f = cell(&c, cf, what, n)?;
        out.push((cell(&c, cl, what, n)?.to_string(), hex(f).ok_or_else(|| Error::new(format!("{what} line {n}: function {f:?}")))?));
    }
    Ok((rows, out))
}

/// `<image>.slot_census.tsv`: thunk -> the native bodies named in any dump column.
pub fn parse_census(text: &str, what: &str) -> Result<BTreeMap<u32, BTreeSet<u32>>, Error> {
    let mut out = BTreeMap::new();
    let mut seen_header = false;
    for (i, l) in text.lines().enumerate() {
        if l.starts_with('#') || l.is_empty() {
            continue;
        }
        let c: Vec<&str> = l.split('\t').collect();
        if c[0] == "thunk" {
            seen_header = true;
            continue;
        }
        if !seen_header {
            return Err(Error::new(format!("{what} line {}: a row before the header", i + 1)));
        }
        let thunk = hex(c[0]).ok_or_else(|| Error::new(format!("{what} line {}: thunk {:?}", i + 1, c[0])))?;
        let natives: &mut BTreeSet<u32> = out.entry(thunk).or_default();
        for w in c.iter().skip(7) {
            if let Some(a) = w.strip_prefix("native ").and_then(hex) {
                natives.insert(a);
            }
        }
    }
    Ok(out)
}

/// The image's address range: a call outside it (into a DLL) is not an edge.
pub fn in_image(a: u32) -> bool {
    (0x0040_0000..0x0320_0000).contains(&a)
}

/// What a `mercs2_probe dump-disasm` listing calls, in `corpus_system`'s grammar: `call 0x…`
/// instructions, the folded `(call 0x…, returns to …)` of a return-address idiom, and `-> 0x…`
/// (a followed `jmp [slot]`). Also the targets of plain `jmp 0x…` (a tail call into another function, or
/// a jump inside this body: the caller keeps those that are functions), and the return addresses of
/// `push 0x<R>; jmp [mem]` (a call through a slot, e.g. an import: the listing follows the slot out of the
/// image and stops, so the code after the call at `R` is a start of its own). The three lists are in
/// listing order, without repeats, in the image.
pub fn listing_edges(listing: &str) -> (Vec<u32>, Vec<u32>, Vec<u32>) {
    fn num(s: &str) -> Option<u32> {
        let d: String = s.chars().take_while(char::is_ascii_hexdigit).collect();
        u32::from_str_radix(&d, 16).ok().filter(|a| in_image(*a))
    }
    let (mut calls, mut jumps, mut returns) = (Vec::new(), Vec::new(), Vec::new());
    let mut last_push: Option<u32> = None;
    let push = |v: &mut Vec<u32>, a: Option<u32>| {
        if let Some(a) = a {
            if !v.contains(&a) {
                v.push(a);
            }
        }
    };
    for l in listing.lines() {
        let t = l.trim_start();
        if let Some(r) = t.strip_prefix("(call 0x") {
            push(&mut calls, num(r));
        } else if let Some(i) = t.find("-> 0x") {
            push(&mut calls, num(&t[i + 5..]));
        } else if let Some((addr, ins)) = t.split_once(": ") {
            if addr.chars().all(|c| c.is_ascii_hexdigit()) {
                let pushed = last_push.take();
                if let Some(r) = ins.strip_prefix("call 0x") {
                    push(&mut calls, num(r));
                } else if let Some(r) = ins.strip_prefix("jmp 0x") {
                    push(&mut jumps, num(r));
                } else if ins.starts_with("jmp dword ptr [") {
                    push(&mut returns, pushed);
                } else if let Some(r) = ins.strip_prefix("push 0x") {
                    last_push = num(r);
                }
            }
        }
    }
    (calls, jumps, returns)
}

/// Everything the walk reads.
#[derive(Clone, Debug, Default)]
pub struct Inputs {
    pub functions: BTreeMap<u32, Function>,
    pub vtables: BTreeMap<u32, Vtable>,
    /// Slot address of a name table -> function (`tables.tsv`: record + offset).
    pub table_slots: BTreeMap<u32, u32>,
    /// Slot thunk -> native bodies.
    pub census: BTreeMap<u32, BTreeSet<u32>>,
    /// Functions the luareg table holds.
    pub luareg: BTreeSet<u32>,
    /// Roots, in walk order: (label, function).
    pub roots: Vec<(String, u32)>,
}

/// Why a function is class [`Class::Reached`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reach {
    pub root: String,
    pub via: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Class {
    Reached(Reach),
    /// Not reached; the address is held by a vtable slot, a name table or the luareg table.
    AddressTaken(Vec<String>),
    Unreferenced,
}

impl Class {
    pub fn name(&self) -> &'static str {
        match self {
            Class::Reached(_) => "reached",
            Class::AddressTaken(_) => "address-taken",
            Class::Unreferenced => "unreferenced",
        }
    }
}

/// The walk's result.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    pub class: BTreeMap<u32, Class>,
    /// Reached addresses with no function in the export (a slot body or call target Ghidra made no
    /// function at): reached, not walked.
    pub external: BTreeMap<u32, Reach>,
    /// Live vtables: address -> (the function that referred to it).
    pub live_vtables: BTreeMap<u32, u32>,
    /// Class tokens read from a decomp that no rtti class has.
    pub unknown_class_refs: BTreeSet<String>,
    /// `vftable_<addr>` tokens that are no rtti vtable.
    pub unknown_addr_refs: BTreeSet<u32>,
    /// Reached `.text` functions with no decomp: a vtable reference in them cannot be seen.
    pub no_decomp_reached: usize,
    /// `?` / `*stack:` callees of walked functions, and `*0x…` callees no slot explains.
    pub unresolved_calls: usize,
    pub unresolved_indirect: usize,
    /// Roots whose function the export lacks.
    pub roots_missing: Vec<(String, u32)>,
    /// Bodies read from a dump (see [`walk_with`]) and the reached addresses no dump held.
    pub bodies_read: usize,
    pub bodies_unread: Vec<u32>,
}

/// Walk from the roots, with no code read from a dump.
pub fn walk(inp: &Inputs) -> Outcome {
    walk_with(inp, &mut |_| None)
}

/// Walk from the roots. `bodies(va)` answers the direct callees of the code at `va` read from a memory
/// dump, or `None` when no dump holds it. It is asked for every reached address whose body the export
/// does not hold whole: a function outside `.text` (SecuROM's relocated bodies, which Ghidra cuts at the
/// return-address idiom) and an address with no function.
pub fn walk_with(inp: &Inputs, bodies: &mut dyn FnMut(u32) -> Option<Vec<u32>>) -> Outcome {
    let mut out = Outcome::default();
    let mut reached: BTreeMap<u32, Reach> = BTreeMap::new();
    let mut queue: VecDeque<u32> = VecDeque::new();

    let mut slot_fn: HashMap<u32, (String, u32, u32)> = HashMap::new(); // slot addr -> (class, slot, fn)
    let mut by_class: HashMap<&str, Vec<u32>> = HashMap::new();
    for v in inp.vtables.values() {
        by_class.entry(v.class.as_str()).or_default().push(v.addr);
        for &(s, f) in &v.slots {
            slot_fn.insert(v.addr + 4 * s, (v.class.clone(), s, f));
        }
    }

    // The in-image stub of each import: a call `ext:DLL!name` runs the thunk whose target is that import.
    let mut import_stubs: HashMap<&str, Vec<u32>> = HashMap::new();
    for f in inp.functions.values() {
        if let Some(i) = &f.thunk_import {
            import_stubs.entry(i.as_str()).or_default().push(f.va);
        }
    }

    let add = |va: u32, root: &str, via: String, reached: &mut BTreeMap<u32, Reach>, queue: &mut VecDeque<u32>, ext: &mut BTreeMap<u32, Reach>| {
        if reached.contains_key(&va) || ext.contains_key(&va) {
            return;
        }
        let r = Reach { root: root.to_string(), via };
        if inp.functions.contains_key(&va) {
            reached.insert(va, r);
        } else {
            ext.insert(va, r);
        }
        queue.push_back(va);
    };

    for (label, va) in &inp.roots {
        if !inp.functions.contains_key(va) {
            out.roots_missing.push((label.clone(), *va));
        }
        add(*va, label, "root".to_string(), &mut reached, &mut queue, &mut out.external);
    }

    while let Some(va) = queue.pop_front() {
        let Some(root) = reached.get(&va).or_else(|| out.external.get(&va)).map(|r| r.root.clone()) else { continue };
        if inp.functions.get(&va).is_none_or(|f| f.block != ".text") {
            match bodies(va) {
                Some(callees) => {
                    out.bodies_read += 1;
                    for c in callees.into_iter().filter(|c| *c != va) {
                        add(c, &root, format!("body 0x{va:08x}"), &mut reached, &mut queue, &mut out.external);
                    }
                }
                None => out.bodies_unread.push(va),
            }
        }
        let Some(f) = inp.functions.get(&va) else { continue };
        if f.no_decomp {
            out.no_decomp_reached += 1;
        }
        out.unresolved_calls += f.unresolved as usize;
        if let Some(t) = f.thunk_target {
            add(t, &root, format!("thunk 0x{va:08x}"), &mut reached, &mut queue, &mut out.external);
        }
        for &c in &f.callees {
            add(c, &root, format!("call 0x{va:08x}"), &mut reached, &mut queue, &mut out.external);
        }
        for i in &f.imports {
            for &t in import_stubs.get(i.as_str()).into_iter().flatten() {
                add(t, &root, format!("import {i} via 0x{va:08x}"), &mut reached, &mut queue, &mut out.external);
            }
        }
        for &s in &f.indirect {
            if let Some((class, slot, target)) = slot_fn.get(&s) {
                add(*target, &root, format!("vtable-slot {class} {slot} via 0x{va:08x}"), &mut reached, &mut queue, &mut out.external);
            } else if let Some(&target) = inp.table_slots.get(&s) {
                add(target, &root, format!("table-slot 0x{s:08x} via 0x{va:08x}"), &mut reached, &mut queue, &mut out.external);
            } else {
                out.unresolved_indirect += 1;
            }
        }
        if let Some(bodies) = inp.census.get(&va) {
            for &b in bodies {
                add(b, &root, format!("slot-body 0x{va:08x}"), &mut reached, &mut queue, &mut out.external);
            }
        }
        for r in &f.vtable_refs {
            let vts: Vec<u32> = match r {
                VtableRef::Class(c) => match by_class.get(c.as_str()) {
                    Some(v) => v.clone(),
                    None => {
                        out.unknown_class_refs.insert(c.clone());
                        continue;
                    }
                },
                VtableRef::Addr(a) => {
                    if inp.vtables.contains_key(a) {
                        vec![*a]
                    } else {
                        out.unknown_addr_refs.insert(*a);
                        continue;
                    }
                }
            };
            for v in vts {
                if out.live_vtables.contains_key(&v) {
                    continue;
                }
                out.live_vtables.insert(v, va);
                let t = &inp.vtables[&v];
                for &(s, target) in &t.slots {
                    add(target, &root, format!("vtable-live {} 0x{v:08x} slot {s} by 0x{va:08x}", t.class), &mut reached, &mut queue, &mut out.external);
                }
            }
        }
    }

    let mut held: HashMap<u32, Vec<String>> = HashMap::new();
    for v in inp.vtables.values() {
        for &(s, f) in &v.slots {
            held.entry(f).or_default().push(format!("vtable {} 0x{:08x} slot {s}", v.class, v.addr));
        }
    }
    for (&s, &f) in &inp.table_slots {
        held.entry(f).or_default().push(format!("table slot 0x{s:08x}"));
    }
    for &f in &inp.luareg {
        held.entry(f).or_default().push("luareg".to_string());
    }
    for &va in inp.functions.keys() {
        let c = match reached.remove(&va) {
            Some(r) => Class::Reached(r),
            None => match held.remove(&va) {
                Some(h) => Class::AddressTaken(h),
                None => Class::Unreferenced,
            },
        };
        out.class.insert(va, c);
    }
    out
}

/// What the port does with a function (the states of `corpus_system`, and `test-only`).
pub fn port_state(rows: &[(String, String, String)]) -> &'static str {
    // rows: (kind, site, item)
    if rows.is_empty() {
        return "none";
    }
    let test = |r: &(String, String, String)| r.2.contains("tests::") || r.1.contains("/tests/");
    let live: Vec<&(String, String, String)> = rows.iter().filter(|r| !test(r)).collect();
    if live.is_empty() {
        return "test-only";
    }
    let kinds: HashSet<&str> = live.iter().map(|r| r.0.as_str()).collect();
    if kinds.contains("stand-in") {
        "stand-in"
    } else if kinds.contains("cites") && kinds.contains("unported") {
        "partial"
    } else if kinds.contains("unported") {
        "unported"
    } else if kinds.contains("cites") {
        "cited"
    } else {
        "named-in-code"
    }
}

/// `<image>.port_index.tsv`: function -> state.
pub fn parse_port_index(text: &str) -> Result<HashMap<u32, &'static str>, Error> {
    let mut rows: HashMap<u32, Vec<(String, String, String)>> = HashMap::new();
    for (i, l) in text.lines().enumerate() {
        if l.is_empty() || l.starts_with('#') || l.starts_with("va\t") {
            continue;
        }
        let c: Vec<&str> = l.split('\t').collect();
        if c.len() < 6 {
            return Err(Error::new(format!("port index line {}: {} cells", i + 1, c.len())));
        }
        let key = hex(if c[1] == "-" { c[0] } else { c[1] }).ok_or_else(|| Error::new(format!("port index line {}: {:?}", i + 1, c[1])))?;
        rows.entry(key).or_default().push((c[3].to_string(), c[5].to_string(), c.get(6).copied().unwrap_or("").to_string()));
    }
    Ok(rows.into_iter().map(|(k, v)| (k, port_state(&v))).collect())
}

/// `CLASSIFICATION.csv`: function -> subsystem label.
pub fn parse_classification(text: &str) -> Result<HashMap<u32, String>, Error> {
    let mut lines = text.lines();
    let h: Vec<&str> = lines.next().ok_or_else(|| Error::new("classification: empty"))?.split(',').collect();
    let ci = h.iter().position(|c| *c == "system").ok_or_else(|| Error::new("classification: no system column"))?;
    let mut out = HashMap::new();
    for (i, l) in lines.enumerate() {
        let c: Vec<&str> = l.split(',').collect();
        let a = hex(c[0]).ok_or_else(|| Error::new(format!("classification line {}: {:?}", i + 2, c[0])))?;
        out.insert(a, c.get(ci).copied().unwrap_or("").to_string());
    }
    Ok(out)
}

/// `systems.json`: subsystem label -> system id, and the ids in order.
pub fn parse_systems(text: &str) -> Result<(Vec<String>, HashMap<String, String>), Error> {
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| Error::new(format!("systems.json: {e}")))?;
    let list = v["systems"].as_array().ok_or_else(|| Error::new("systems.json: no systems array"))?;
    let (mut ids, mut map) = (Vec::new(), HashMap::new());
    for s in list {
        let id = s["id"].as_str().ok_or_else(|| Error::new("systems.json: a system without an id"))?.to_string();
        for m in s["modules"].as_array().ok_or_else(|| Error::new(format!("systems.json: {id} has no modules")))? {
            let m = m.as_str().ok_or_else(|| Error::new("systems.json: a module that is no string"))?;
            if let Some(prev) = map.insert(m.to_string(), id.clone()) {
                return Err(Error::new(format!("systems.json: module {m} is in {prev} and {id}")));
            }
        }
        ids.push(id);
    }
    Ok((ids, map))
}

/// `hits.tsv` of a capture: function -> calls.
pub fn parse_hits(text: &str, what: &str) -> Result<BTreeMap<u32, u64>, Error> {
    let mut lines = text.lines().filter(|l| !l.starts_with('#') && !l.is_empty());
    let header = lines.next().ok_or_else(|| Error::new(format!("{what}: empty")))?;
    let [cv, cc] = columns(header, &["va", "calls"], what)?[..] else { unreachable!() };
    let mut out = BTreeMap::new();
    for (i, l) in lines.enumerate() {
        let c: Vec<&str> = l.split('\t').collect();
        let v = cell(&c, cv, what, i + 2)?;
        let va = u32::from_str_radix(v.trim_start_matches("0x"), 16).map_err(|_| Error::new(format!("{what} line {}: va {v:?}", i + 2)))?;
        let n: u64 = cell(&c, cc, what, i + 2)?.parse().map_err(|_| Error::new(format!("{what} line {}: calls", i + 2)))?;
        *out.entry(va).or_insert(0) += n;
    }
    Ok(out)
}

/// Every `original/hits.tsv` under `root`, sorted.
pub fn find_hits(root: &Path) -> Result<Vec<std::path::PathBuf>, Error> {
    fn go(d: &Path, out: &mut Vec<std::path::PathBuf>) -> Result<(), Error> {
        let rd = std::fs::read_dir(d).map_err(|e| Error::new(format!("cannot read {}: {e}", d.display())))?;
        for e in rd {
            let p = e.map_err(|e| Error::new(e.to_string()))?.path();
            if p.is_dir() {
                go(&p, out)?;
            } else if p.file_name().is_some_and(|n| n == "hits.tsv") && p.parent().and_then(|q| q.file_name()).is_some_and(|n| n == "original") {
                out.push(p);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    go(root, &mut out)?;
    out.sort();
    Ok(out)
}

/// A function a capture saw run that the walk did not class as reached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hole {
    pub va: u32,
    pub name: String,
    pub calls: u64,
    /// `None`: the capture's address is no function of the export.
    pub class: Option<&'static str>,
    /// `edge-missed` (a caller is reached), `held-by-data` (address-taken), `callers-unreached`,
    /// `no-entry` (no caller, no holder) or `not-a-function`; several joined by `+`.
    pub cause: String,
    pub what_would_reach_it: String,
    /// No caller of it is itself a hole: fixing this one reaches the callers' subtree.
    pub head: bool,
}

/// The holes of `hits` (calls above 0) against `out`.
pub fn holes(inp: &Inputs, out: &Outcome, hits: &BTreeMap<u32, u64>) -> Vec<Hole> {
    let hole_set: BTreeSet<u32> = hits
        .iter()
        .filter(|(va, &n)| n > 0 && !matches!(out.class.get(va), Some(Class::Reached(_))) && !out.external.contains_key(va))
        .map(|(va, _)| *va)
        .collect();
    hole_set
        .iter()
        .map(|&va| {
            let calls = hits[&va];
            let Some(f) = inp.functions.get(&va) else {
                return Hole { va, name: "-".into(), calls, class: None, cause: "not-a-function".into(), what_would_reach_it: "an address with no function in the export: a function Ghidra did not make, or an address inside one".into(), head: true };
            };
            let c = &out.class[&va];
            let reached = |c: &u32| matches!(out.class.get(c), Some(Class::Reached(_)));
            let show = |c: &u32| {
                let cls = out.class.get(c).map_or("not-a-function", |x| x.name());
                format!("0x{c:08x} ({cls}, ran {})", hits.get(c).copied().unwrap_or(0))
            };
            let mut seen_callers = BTreeSet::new();
            let callers: Vec<u32> = f.callers.iter().copied().filter(|c| seen_callers.insert(*c)).collect();
            let (rc, uc): (Vec<u32>, Vec<u32>) = callers.iter().partition(|c| reached(c));
            let mut cause = Vec::new();
            let mut why = Vec::new();
            if !rc.is_empty() {
                cause.push("edge-missed");
                why.push(format!("reached caller(s) {} call it by an edge the walk does not follow", rc.iter().map(show).collect::<Vec<_>>().join(" ")));
            }
            if let Class::AddressTaken(h) = c {
                cause.push("held-by-data");
                for h in h {
                    if let Some(rest) = h.strip_prefix("vtable ") {
                        why.push(format!("a reached function referring to the vtable {rest}"));
                    } else {
                        why.push(format!("a root or edge reaching its holder: {h}"));
                    }
                }
            }
            if rc.is_empty() && !uc.is_empty() {
                cause.push("callers-unreached");
                why.push(format!("one of its callers reached: {}", uc.iter().take(6).map(show).collect::<Vec<_>>().join(" ")));
            }
            if cause.is_empty() {
                cause.push("no-entry");
                why.push("a root: no caller and no data holds its address".into());
            }
            let head = !callers.iter().any(|c| hole_set.contains(c));
            Hole { va, name: f.name.clone(), calls, class: Some(c.name()), cause: cause.join("+"), what_would_reach_it: why.join("; "), head }
        })
        .collect()
}

/// The reach table: one row per function, then one per reached address the export has no function for.
pub fn to_tsv(
    inp: &Inputs,
    out: &Outcome,
    system_of: &dyn Fn(u32) -> (String, String),
    port_of: &dyn Fn(u32) -> &'static str,
) -> String {
    let mut s = String::from("va\tname\tclass\troot\tvia\tsystem\tsubsystem\tport\theld_by\tblock\n");
    for (&va, f) in &inp.functions {
        let c = &out.class[&va];
        let (root, via, held) = match c {
            Class::Reached(r) => (r.root.clone(), r.via.clone(), "-".to_string()),
            Class::AddressTaken(h) => ("-".into(), "-".into(), h.join("; ")),
            Class::Unreferenced => ("-".into(), "-".into(), "-".into()),
        };
        let (sys, sub) = system_of(va);
        s.push_str(&format!("0x{va:08x}\t{}\t{}\t{root}\t{via}\t{sys}\t{sub}\t{}\t{held}\t{}\n", f.name, c.name(), port_of(va), f.block));
    }
    for (&va, r) in &out.external {
        let (sys, sub) = system_of(va);
        s.push_str(&format!("0x{va:08x}\t(no function in the export)\treached\t{}\t{}\t{sys}\t{sub}\t{}\t-\t-\n", r.root, r.via, port_of(va)));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(va: u32, block: &str, callees: &[&str], decomp: &str, thunk_target: Option<u32>, callers: &[u32]) -> String {
        let callers: Vec<String> = callers.iter().map(|c| format!("{{\"site\":\"0x00000000\",\"function\":\"0x{c:08x}\"}}")).collect();
        let callees: Vec<String> = callees.iter().map(|c| format!("\"{c}\"")).collect();
        format!(
            "{{\"kind\":\"function\",\"va\":\"0x{va:08x}\",\"name\":\"F{va:x}\",\"block\":\"{block}\",\"size\":16,\"thunk_target\":{},\"callers\":[{}],\"callees\":[{}],\"decomp\":\"{decomp}\",\"decomp_error\":null}}",
            thunk_target.map(|t| format!("\"0x{t:08x}\"")).unwrap_or("null".into()),
            callers.join(","),
            callees.join(",")
        )
    }

    /// A -> B -> A (a cycle); B refers to Foo::vftable (slots C, D); A calls through Baz slot 0 (J);
    /// A calls slot thunk T whose native body is F; G is in a name table; H is in the vtable Bar nothing
    /// refers to; I is held by nothing; S is a moved body in `.securom` that calls I and A calls it;
    /// 0x01aaff10 is SecuROM's entry (a leaf) and calls X; C1 calls D1 only.
    fn fixture() -> Inputs {
        let mut j = vec![r#"{"kind":"image","image_id":"t"}"#.to_string()];
        j.push(rec(0x401000, ".text", &["0x00401100", "*0x00a00000", "0x00401500", "0x02a30000", "0x01aaff10"], "", None, &[0x401100]));
        j.push(rec(0x401100, ".text", &["0x00401000"], "x = Foo::vftable;", None, &[0x401000]));
        j.push(rec(0x401300, ".text", &[], "", None, &[]));
        j.push(rec(0x401400, ".text", &[], "", None, &[]));
        j.push(rec(0x401500, ".text", &[], "", None, &[0x401000]));
        j.push(rec(0x401600, ".text", &[], "", None, &[]));
        j.push(rec(0x401700, ".text", &[], "", None, &[]));
        j.push(rec(0x401800, ".text", &[], "", None, &[]));
        j.push(rec(0x401900, ".text", &[], "", None, &[]));
        j.push(rec(0x401a00, ".text", &[], "", None, &[0x401000]));
        j.push(rec(0x401b00, ".text", &[], "", None, &[]));
        j.push(rec(0x02a30000, ".securom", &["0x00401900"], "", None, &[0x401000]));
        j.push(rec(0x01aaff10, "Stext", &["0x00401a80"], "", None, &[0x401000]));
        j.push(rec(0x401a80, ".text", &[], "", None, &[0x01aaff10]));
        j.push(rec(0x401c00, ".text", &["0x00401d00"], "", None, &[]));
        j.push(rec(0x401d00, ".text", &[], "", None, &[0x401c00]));
        j.push(rec(0x401e00, ".text", &[], "", Some(0x401f00), &[]));
        j.push(rec(0x401f00, ".text", &[], "", None, &[0x401e00]));
        j.push(r#"{"kind":"end","functions":15}"#.to_string());
        let functions = parse_functions(&j.join("\n"), "fixture").unwrap();
        let rtti = "abi\traw_name\tclass\tvtable\tsubobject_offset\tslot\tfunction\tdeleting_destructor\n\
msvc\t.?AVFoo@@\tFoo\t0x00900000\t0\t0\t0x00401300\t0\n\
msvc\t.?AVFoo@@\tFoo\t0x00900000\t0\t1\t0x00401400\t0\n\
msvc\t.?AVBaz@@\tBaz\t0x00a00000\t0\t0\t0x00401a00\t0\n\
msvc\t.?AVBaz@@\tBaz\t0x00a00000\t0\t1\t0x00401b00\t0\n\
msvc\t.?AVBar@@\tBar\t0x00b00000\t0\t0\t0x00401800\t0\n";
        let census = "# slot-census\nthunk\tname\tslot\tinit\tcensus\thead\tprologue\td0\td1\n0x00401500\tt\t0x1\t0x2\tnative\tplain\t0\tnative 0x00401600\tinit\n";
        let tables = crate::tables::parse_tsv("# tables image=t\nrecord\tname\toffset\tfunction\n0x00c00000\tN\t0x8\t0x00401700\n", "t").unwrap();
        Inputs {
            functions,
            vtables: parse_rtti(rtti, "rtti").unwrap(),
            table_slots: tables.iter().map(|t| (t.record + t.offset, t.function)).collect(),
            census: parse_census(census, "census").unwrap(),
            luareg: BTreeSet::new(),
            roots: vec![("entry".into(), 0x401000)],
        }
    }

    fn reach(o: &Outcome, va: u32) -> &Reach {
        match &o.class[&va] {
            Class::Reached(r) => r,
            c => panic!("0x{va:x} is {c:?}"),
        }
    }

    #[test]
    fn a_cycle_ends_and_reaches_each_function_once() {
        let o = walk(&fixture());
        assert_eq!(reach(&o, 0x401000).via, "root");
        assert_eq!(reach(&o, 0x401100).via, "call 0x00401000");
    }

    #[test]
    fn a_vtable_a_reached_function_refers_to_goes_live() {
        let o = walk(&fixture());
        assert_eq!(o.live_vtables.get(&0x900000), Some(&0x401100));
        assert!(reach(&o, 0x401300).via.starts_with("vtable-live Foo"));
        assert!(reach(&o, 0x401400).via.starts_with("vtable-live Foo"));
        assert_eq!(reach(&o, 0x401300).root, "entry");
        // Bar is referred to by nothing: its slot stays unknown.
        assert!(!o.live_vtables.contains_key(&0xb00000));
    }

    #[test]
    fn a_call_through_one_slot_reaches_that_slot_only() {
        let o = walk(&fixture());
        assert!(reach(&o, 0x401a00).via.starts_with("vtable-slot Baz 0"));
        assert_eq!(o.class[&0x401b00], Class::AddressTaken(vec!["vtable Baz 0x00a00000 slot 1".into()]));
    }

    #[test]
    fn a_slot_thunk_reaches_its_native_body() {
        let o = walk(&fixture());
        assert_eq!(reach(&o, 0x401600).via, "slot-body 0x00401500");
    }

    #[test]
    fn a_moved_body_in_a_securom_block_is_walked_through() {
        let o = walk(&fixture());
        assert_eq!(reach(&o, 0x02a30000).via, "call 0x00401000");
        // 0x401900 is called only from the moved body in `.securom`.
        assert_eq!(reach(&o, 0x401900).via, "call 0x02a30000");
    }

    #[test]
    fn no_block_is_a_stop() {
        let o = walk(&fixture());
        assert_eq!(reach(&o, 0x01aaff10).via, "call 0x00401000");
        // 0x401a80 is called only from 0x01aaff10, a function in block `Stext`.
        assert_eq!(reach(&o, 0x401a80).via, "call 0x01aaff10");
    }

    /// The moved body of `0x004599f0`'s slot in the mid-mission dump: `dump-disasm` follows the import and
    /// stops, so the code after it is a second read at the pushed return address, where the main loop is called.
    #[test]
    fn a_moved_body_and_its_return_address_reach_the_main_loop() {
        let rec = |va, block: &str, callees: &[&str]| rec(va, block, callees, "", None, &[]);
        let mut j = vec![r#"{"kind":"image","image_id":"t"}"#.to_string()];
        j.push(rec(0x4599f0, ".text", &[]).replace("\"thunk_target\":null", "\"thunk_target\":\"0x02484c60\""));
        j.push(rec(0x02484c60, ".securom", &["0x0074b760"]));
        j.push(rec(0x0074b760, ".text", &[]));
        j.push(rec(0x00631b10, ".text", &["0x00631670"]));
        j.push(rec(0x00631670, ".text", &["0x00630ef0"]));
        j.push(rec(0x00630ef0, ".text", &[]));
        j.push(r#"{"kind":"end","functions":6}"#.to_string());
        let inp = Inputs { functions: parse_functions(&j.join("\n"), "fixture").unwrap(), roots: vec![("entry".into(), 0x4599f0)], ..Inputs::default() };
        let first = LISTING.split("-- block 0x02484c86").next().unwrap();
        let second = format!("-- block 0x02484c86\n{}", LISTING.split("-- block 0x02484c86\n").nth(1).unwrap());
        let listing = |va: u32| match va {
            0x02484c60 => Some(first),
            0x02484c86 => Some(second.as_str()),
            _ => None,
        };
        let o = walk_with(&inp, &mut |va| {
            let (calls, _, returns) = listing_edges(listing(va)?);
            Some(calls.into_iter().chain(returns).collect())
        });
        assert_eq!(reach(&o, 0x02484c60).via, "thunk 0x004599f0");
        assert_eq!(o.external[&0x02484c86].via, "body 0x02484c60");
        assert_eq!(reach(&o, 0x00631b10).via, "body 0x02484c86");
        assert_eq!(reach(&o, 0x00630ef0).via, "call 0x00631670");
        assert_eq!(reach(&o, 0x00630ef0).root, "entry");
    }

    #[test]
    fn an_address_taken_function_stays_unknown_and_an_unheld_one_is_unreferenced() {
        let o = walk(&fixture());
        assert_eq!(o.class[&0x401700], Class::AddressTaken(vec!["table slot 0x00c00008".into()]));
        assert_eq!(o.class[&0x401800], Class::AddressTaken(vec!["vtable Bar 0x00b00000 slot 0".into()]));
        assert_eq!(o.class[&0x401c00], Class::Unreferenced);
    }

    #[test]
    fn a_thunk_target_is_followed_only_from_a_reached_thunk() {
        let mut i = fixture();
        assert_eq!(walk(&i).class[&0x401f00], Class::Unreferenced);
        i.roots.push(("lua:X".into(), 0x401e00));
        let o = walk(&i);
        assert_eq!(reach(&o, 0x401f00).via, "thunk 0x00401e00");
        assert_eq!(reach(&o, 0x401f00).root, "lua:X");
    }

    #[test]
    fn a_call_to_an_import_reaches_the_stub_that_forwards_to_it() {
        let mut j = vec![r#"{"kind":"image","image_id":"t"}"#.to_string()];
        j.push(rec(0x401000, ".text", &["ext:D3DX9_36.DLL!Foo"], "", None, &[]));
        j.push(rec(0x401100, ".text", &[], "", None, &[]).replace("\"thunk_target\":null", "\"thunk_target\":\"ext:D3DX9_36.DLL!Foo\""));
        j.push(rec(0x401200, ".text", &[], "", None, &[]).replace("\"thunk_target\":null", "\"thunk_target\":\"ext:D3DX9_36.DLL!Bar\""));
        j.push(r#"{"kind":"end","functions":3}"#.to_string());
        let inp = Inputs { functions: parse_functions(&j.join("\n"), "fixture").unwrap(), roots: vec![("entry".into(), 0x401000)], ..Inputs::default() };
        let o = walk(&inp);
        assert_eq!(reach(&o, 0x401100).via, "import ext:D3DX9_36.DLL!Foo via 0x00401000");
        assert_eq!(o.class[&0x401200], Class::Unreferenced);
    }

    /// pc-v10 `0x02484c60` in the mid-mission dump, as `dump-disasm` lists it.
    const LISTING: &str = "[dump-disasm] x.dmp (build v1.0)\n\
-- block 0x02484c60 <FUN_02484c60>\n\
  2484c60: push esi\n\
  2484c61: push 0x2484c77\n\
  2484c66: jmp 0x74b760 <FUN_0074b760>\n\
     (call 0x74b760 <FUN_0074b760>, returns to 0x2484c77)\n\
-- block 0x02484c77\n\
  2484c77: push 0x2484c86\n\
  2484c7c: jmp dword ptr [0xb05164]\n\
     -> 0x77a8c0\n\
-- block 0x02484c86\n\
  2484c86: mov ecx,[esp+0x10]\n\
  2484caa: call 0x631b10 <FUN_00631b10>\n\
  2484caf: call dword ptr [0x12345]\n\
  2484cb5: call 0x7ffff0000\n\
  2484cb9: jmp 0x2484cd0\n";

    #[test]
    fn a_listing_gives_the_calls_of_a_moved_body() {
        let (calls, jumps, returns) = listing_edges(LISTING);
        assert_eq!(calls, vec![0x74b760, 0x77a8c0, 0x631b10]);
        assert_eq!(jumps, vec![0x74b760, 0x2484cd0]);
        // `push 0x2484c86; jmp [0xb05164]` is a call through a slot returning to 0x2484c86; the immediate
        // `push 0x2484c77; jmp 0x74b760` is not (the listing already continues at its return address).
        assert_eq!(returns, vec![0x2484c86]);
    }

    #[test]
    fn a_body_read_from_a_dump_adds_its_calls_as_edges() {
        let mut i = fixture();
        // The moved body 0x02a30000 (block `.securom`) and an address with no function (0x777000) are read; the
        // `.text` function 0x401600 is not.
        i.census.get_mut(&0x401500).unwrap().insert(0x777000);
        let mut asked = Vec::new();
        let o = walk_with(&i, &mut |va| {
            asked.push(va);
            match va {
                0x02a30000 => Some(vec![0x401a90]),
                0x777000 => Some(vec![0x401aa0, 0x777000]),
                _ => None,
            }
        });
        asked.sort();
        // Asked: the two, the two addresses their bodies call (no function either) and the function in
        // `Stext`; never a `.text` function.
        assert_eq!(asked, vec![0x401a90, 0x401aa0, 0x777000, 0x01aaff10, 0x02a30000]);
        assert_eq!(o.bodies_read, 2);
        let mut unread = o.bodies_unread.clone();
        unread.sort();
        assert_eq!(unread, vec![0x401a90, 0x401aa0, 0x01aaff10]);
        assert_eq!(o.external[&0x777000].via, "slot-body 0x00401500");
        assert_eq!(o.external[&0x401a90].via, "body 0x02a30000");
        assert_eq!(o.external[&0x401aa0].via, "body 0x00777000");
        assert_eq!(reach(&o, 0x401a80).via, "call 0x01aaff10");
    }

    #[test]
    fn an_address_no_dump_holds_is_listed_unread() {
        let o = walk_with(&fixture(), &mut |_| None);
        let mut unread = o.bodies_unread.clone();
        unread.sort();
        assert_eq!(unread, vec![0x01aaff10, 0x02a30000]);
        assert_eq!(o.bodies_read, 0);
    }

    #[test]
    fn a_reached_address_with_no_function_is_listed_apart() {
        let mut i = fixture();
        i.census.get_mut(&0x401500).unwrap().insert(0x777000);
        let o = walk(&i);
        assert_eq!(o.external[&0x777000].via, "slot-body 0x00401500");
    }

    #[test]
    fn every_function_has_exactly_one_class() {
        let i = fixture();
        let o = walk(&i);
        assert_eq!(o.class.len(), i.functions.len());
    }

    #[test]
    fn holes_are_what_a_capture_ran_and_the_walk_did_not_reach() {
        let i = fixture();
        let o = walk(&i);
        let hits: BTreeMap<u32, u64> = [(0x401000, 5), (0x401800, 2), (0x401c00, 1), (0x401d00, 3), (0x401b00, 0), (0x123456, 1)].into();
        let h = holes(&i, &o, &hits);
        let vas: Vec<u32> = h.iter().map(|h| h.va).collect();
        assert_eq!(vas, vec![0x123456, 0x401800, 0x401c00, 0x401d00]);
        let by = |va| h.iter().find(|h| h.va == va).unwrap();
        assert!(by(0x401800).what_would_reach_it.contains("vtable Bar 0x00b00000 slot 0"));
        assert!(by(0x401c00).head);
        assert!(!by(0x401d00).head);
        assert_eq!(by(0x123456).class, None);
        assert_eq!(by(0x123456).cause, "not-a-function");
        assert_eq!(by(0x401800).cause, "held-by-data");
        assert_eq!(by(0x401c00).cause, "no-entry");
        assert_eq!(by(0x401d00).cause, "callers-unreached");
        assert!(by(0x401d00).what_would_reach_it.contains("0x00401c00 (unreferenced, ran 1)"));
    }

    #[test]
    fn the_decomp_names_vtables_by_class_or_address() {
        assert_eq!(vtable_refs("*p = hkBaseObject::vftable;"), vec![VtableRef::Class("hkBaseObject".into())]);
        assert_eq!(vtable_refs("*p = ns::Cls::vftable; q = PTR_vftable_00e74db8;"), vec![VtableRef::Class("ns::Cls".into()), VtableRef::Addr(0x00e74db8)]);
        assert_eq!(vtable_refs("x = foo(); y = vftable;"), Vec::<VtableRef>::new());
    }

    #[test]
    fn port_states_follow_the_port_index_kinds() {
        let r = |k: &str, s: &str, i: &str| (k.to_string(), s.to_string(), i.to_string());
        assert_eq!(port_state(&[]), "none");
        assert_eq!(port_state(&[r("code", "a/src/x.rs:1", "tests::t")]), "test-only");
        assert_eq!(port_state(&[r("cites", "a/src/x.rs:1", ""), r("unported", "a/src/x.rs:2", "")]), "partial");
        assert_eq!(port_state(&[r("cites", "a/src/x.rs:1", ""), r("stand-in", "a/src/x.rs:2", "")]), "stand-in");
        assert_eq!(port_state(&[r("code", "a/src/x.rs:1", "")]), "named-in-code");
    }
}
