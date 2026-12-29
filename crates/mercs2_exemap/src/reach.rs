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
//! The image's own bytes add edges ([`crate::reachscan`]): every address in `.text` that is reached (an
//! export function or not) is decoded, and
//! - `call` / `jmp`: a direct near branch to another start (the site is in the `via`);
//! - `takes-address`: an immediate or displacement that is a function start; `takes-address-code`: one that
//!   is a code address with no export function but where the compiler starts a function
//!   ([`crate::reachscan::Scan::looks_like_start`]);
//! - `table`: an operand that names a data address makes the data object there live (it runs to the next
//!   named address, [`crate::reachscan::DataIndex`]); each aligned dword in it that is a function start is an
//!   edge; `luareg-table` when the function is one the luareg table holds, `table-code` when the dword is a
//!   start-looking code address with no export function;
//! - `data-chain` / `data-chain-code`: a dword in a live object that points into data makes that object live;
//! - `eh-funclet` / `eh-funclet-code`: the same below an object whose first dword is the C++ exception
//!   FuncInfo magic.
//!
//! A function is attributed to the strongest edge that reaches it: call, then takes-address, then table,
//! then data-chain. A function with no `.text` bytes to decode is read from a dump (below).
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
//!
//! Every edge the walk applies is kept in [`Outcome::edges`], also those to addresses already walked; the
//! `traces` command ([`crate::traces`]) reads them. Recording changes no class, root or attribution.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use serde::Deserialize;

use crate::reachscan::{decode_function, Operands, RefKind, Scan};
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
    /// Caller records the export lists, with or without a function around the site.
    pub caller_sites: u32,
    /// The sites of those records that lie in no function of the export.
    pub nofunction_sites: Vec<u32>,
    pub no_decomp: bool,
}

#[derive(Deserialize)]
struct CallerRec {
    site: Option<String>,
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
                let callers = r.callers.ok_or_else(|| at("function without callers".into()))?;
                f.caller_sites = callers.len() as u32;
                for c in callers {
                    if c.function.is_none() {
                        if let Some(s) = c.site.as_deref().and_then(hex) {
                            f.nofunction_sites.push(s);
                        }
                    }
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

/// `<image>.luareg.tsv`: where each row's function dword should be, `table + 8 * index + 4` (a `luaL_Reg` is
/// `{name, function}`), with the function it should hold.
pub fn parse_luareg_slots(text: &str, what: &str) -> Result<Vec<(u32, u32, String)>, Error> {
    let mut lines = text.lines();
    let header = lines.next().ok_or_else(|| Error::new(format!("{what}: empty")))?;
    let [ct, ci, cn, cf] = columns(header, &["table", "index", "name", "function"], what)?[..] else { unreachable!() };
    lines
        .enumerate()
        .map(|(i, l)| {
            let c: Vec<&str> = l.split('\t').collect();
            let n = i + 2;
            let (t, x, f) = (cell(&c, ct, what, n)?, cell(&c, ci, what, n)?, cell(&c, cf, what, n)?);
            let table = hex(t).ok_or_else(|| Error::new(format!("{what} line {n}: table {t:?}")))?;
            let index: u32 = x.parse().map_err(|_| Error::new(format!("{what} line {n}: index {x:?}")))?;
            let func = hex(f).ok_or_else(|| Error::new(format!("{what} line {n}: function {f:?}")))?;
            let name = cell(&c, cn, what, n)?;
            Ok((table + 8 * index + 4, func, name.rsplit('.').next().unwrap_or(name).to_string()))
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

/// `(target, site)` pairs.
pub type Edges = Vec<(u32, u32)>;

/// What a `mercs2_probe dump-disasm` listing calls, in `corpus_system`'s grammar: `call 0x…`
/// instructions, the folded `(call 0x…, returns to …)` of a return-address idiom, and `-> 0x…`
/// (a followed `jmp [slot]`). Also the targets of plain `jmp 0x…` (a tail call into another function, or
/// a jump inside this body: the caller keeps those that are functions), and the return addresses of
/// `push 0x<R>; jmp [mem]` (a call through a slot, e.g. an import: the listing follows the slot out of the
/// image and stops, so the code after the call at `R` is a start of its own). The three lists hold
/// `(target, site)` in listing order, without repeated targets, in the image; the site is the address of the
/// instruction the listing shows the edge on.
pub fn listing_edges(listing: &str) -> (Edges, Edges, Edges) {
    fn num(s: &str) -> Option<u32> {
        let d: String = s.chars().take_while(char::is_ascii_hexdigit).collect();
        u32::from_str_radix(&d, 16).ok().filter(|a| in_image(*a))
    }
    let (mut calls, mut jumps, mut returns) = (Vec::new(), Vec::new(), Vec::new());
    let mut last_push: Option<u32> = None;
    let mut last_site = 0u32;
    let push = |v: &mut Vec<(u32, u32)>, a: Option<u32>, site: u32| {
        if let Some(a) = a {
            if !v.iter().any(|e| e.0 == a) {
                v.push((a, site));
            }
        }
    };
    for l in listing.lines() {
        let t = l.trim_start();
        if let Some(r) = t.strip_prefix("(call 0x") {
            push(&mut calls, num(r), last_site);
        } else if let Some(i) = t.find("-> 0x") {
            push(&mut calls, num(&t[i + 5..]), last_site);
        } else if let Some((addr, ins)) = t.split_once(": ") {
            if addr.chars().all(|c| c.is_ascii_hexdigit()) {
                let site = u32::from_str_radix(addr, 16).unwrap_or(0);
                last_site = site;
                let pushed = last_push.take();
                if let Some(r) = ins.strip_prefix("call 0x") {
                    push(&mut calls, num(r), site);
                } else if let Some(r) = ins.strip_prefix("jmp 0x") {
                    push(&mut jumps, num(r), site);
                } else if ins.starts_with("jmp dword ptr [") {
                    push(&mut returns, pushed, site);
                } else if let Some(r) = ins.strip_prefix("push 0x") {
                    last_push = num(r);
                }
            }
        }
    }
    (calls, jumps, returns)
}

/// What a body read from a dump lists: its edges `(target, site)` and the operands its instructions name
/// `(site, value)` ([`crate::reachscan::listing_operands`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Body {
    pub edges: Vec<(u32, u32)>,
    pub values: Vec<(u32, u32)>,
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
    /// What the image's bytes say: decoded code and the data objects. `None` walks the export alone.
    pub scan: Option<std::rc::Rc<Scan>>,
    /// The addresses of the dwords of the luareg tables that hold the functions (`table + 8 * index + 4`).
    pub luareg_slots: BTreeSet<u32>,
    /// The block of the program's own code (the one with most functions): its functions are decoded up front, and
    /// without a scan a function in another block is read from a dump.
    pub text_block: String,
    /// The reviewed function tables of the image ([`crate::functiontables`]): `(start, end, label)`.
    pub declared: Vec<(u32, u32, String)>,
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
    /// The luareg table holds it and no other edge reaches it: a script could call it only if something looks
    /// the binding up at run time.
    LuaRegistered(Reach),
    /// Reached only through a [`Class::LuaRegistered`] function (a second walk from that set).
    BelowLuaRegistered(Reach),
    /// Not reached; the address is held by a vtable slot, a name table or the luareg table.
    AddressTaken(Vec<String>),
    Unreferenced,
}

impl Class {
    /// The walk entered it: reached, or reached only through the `lua-registered` functions.
    pub fn is_walked(&self) -> bool {
        matches!(self, Class::Reached(_) | Class::LuaRegistered(_) | Class::BelowLuaRegistered(_))
    }

    pub fn name(&self) -> &'static str {
        match self {
            Class::Reached(_) => "reached",
            Class::LuaRegistered(_) => "lua-registered",
            Class::BelowLuaRegistered(_) => "below-lua-registered",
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
    /// The same for addresses only the walk from the `lua-registered` functions reaches.
    pub external_below: BTreeMap<u32, Reach>,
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
    /// Live data objects: start -> the function whose operand started the chain that reached it.
    pub live_objects: BTreeMap<u32, u32>,
    /// Live objects that are an exception FuncInfo (magic `0x19930520..22`), counted once per chain root.
    pub eh_funcinfo: usize,
    /// Instructions that did not decode, switch tables read, `call`/`jmp` targets the export lists and the
    /// decoder does not, and operands that are code addresses that start no function.
    pub decode_invalid: usize,
    pub switch_tables: usize,
    pub export_only_calls: usize,
    /// The operands of reached `.text` addresses that are no function of the export, decoded from the image.
    pub external_ops: HashMap<u32, Operands>,
    /// The first of them: (function, callee).
    pub export_only_sample: Vec<(u32, u32)>,
    pub code_values_not_starts: usize,
    /// `jmp [slot]` functions reached whose slot holds, in the image and in every runtime image, a first-call or VM stub
    /// (or no code address): function -> (site, slot, code words seen). Their bodies are in no capture.
    pub unread_slots: BTreeMap<u32, (u32, u32, usize)>,
    /// Memory operands of walked `.text` code into data that read bytes, words or floats: a table of scalars, which does not
    /// make its object live.
    pub scalar_operands: usize,
    /// Non-null entries of a declared function table that are no code address (not made starts).
    pub declared_skipped: Vec<(u32, u32)>,
    /// Every edge the walk applied, in the order it applied them: also those to addresses already walked.
    pub edges: Vec<Edge>,
    /// The data objects the walk from the roots made live: start -> end (extent), the same objects as `live_objects`.
    pub objects: BTreeMap<u32, u32>,
}

/// One edge the walk applied: `from` leads to `to` by `kind` (the first word of the attribution the walk gave it),
/// at the instruction `site` when the edge is on one. `phase2`: the edge was made by the walk from the
/// `lua-registered` functions, not by the walk from the roots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edge {
    pub from: u32,
    pub to: u32,
    pub kind: &'static str,
    pub site: Option<u32>,
    pub phase2: bool,
}

/// Every edge kind the walk writes, the first word of its attribution. [`edge_kind`] maps an attribution to one of them.
const EDGE_KINDS: [&str; 27] = [
    "root",
    "lua-registered",
    "call",
    "jmp",
    "return",
    "thunk",
    "import",
    "body",
    "slot",
    "slot-runtime",
    "slot-body",
    "vtable-ref",
    "vtable-slot",
    "vtable-live",
    "table-ref",
    "table-slot",
    "takes-address",
    "takes-address-code",
    "declared-table",
    "object",
    "object-chain",
    "table",
    "data-chain",
    "eh-funclet",
    "table-code",
    "data-chain-code",
    "eh-funclet-code",
];

/// The kind of an attribution string: its first word, one of [`EDGE_KINDS`]. `None` for a first word the walk does not write.
fn edge_kind(via: &str) -> Option<&'static str> {
    let first = via.split(' ').next().unwrap_or("");
    EDGE_KINDS.iter().copied().find(|k| *k == first)
}

/// The instruction an attribution names (`@0x…`), if it names one.
fn via_site(via: &str) -> Option<u32> {
    let i = via.find("@0x")?;
    let d: String = via[i + 3..].chars().take_while(char::is_ascii_hexdigit).collect();
    u32::from_str_radix(&d, 16).ok()
}

/// The strength of an edge; a function is attributed to the strongest edge that reaches it.
const TIER_CALL: u8 = 0;
const TIER_ADDRESS: u8 = 1;
const TIER_TABLE: u8 = 2;
const TIER_CHAIN: u8 = 3;

struct State<'a> {
    inp: &'a Inputs,
    reached: BTreeMap<u32, Reach>,
    ext: BTreeMap<u32, Reach>,
    queue: BTreeSet<(u8, u64, u32)>,
    pending: HashMap<u32, (u8, u64)>,
    done: HashSet<u32>,
    seq: u64,
    /// Live data objects: start -> the function whose operand named the chain's first object.
    live: BTreeMap<u32, u32>,
    eh_funcinfo: usize,
    /// The second walk (from the luareg functions the first did not reach) is running; the addresses it adds first.
    phase2: bool,
    p2: HashSet<u32>,
    /// Reached `.text` addresses the export has no function at: code, so a start rule's "a function starts nearby"
    /// holds within 0x2000 of one as it does of an export function.
    anchors: BTreeSet<u32>,
    /// Code addresses of the right shape that no function or anchor was near yet: per address, every edge that
    /// named it (`from`, root, attribution, tier). The first is the attribution; the rest only add edges.
    parked: BTreeMap<u32, Vec<(u32, String, String, u8)>>,
    declared_skipped: Vec<(u32, u32)>,
    edges: Vec<Edge>,
    /// Live objects of the walk from the roots: start -> end.
    objects: BTreeMap<u32, u32>,
}

impl State<'_> {
    /// A code address named by a table, a chain or an operand. When it has the shape of a start it is queued (an
    /// anchor or export function within 0x2000 bytes) or parked until one is; false when it has no such shape.
    fn code_start(&mut self, sc: &Scan, from: u32, v: u32, root: &str, via: String, tier: u8) -> bool {
        if !sc.start_shape(v) {
            return false;
        }
        if sc.near_start(v, &self.anchors) {
            self.add(from, v, root, via, tier);
        } else {
            self.parked.entry(v).or_default().push((from, root.to_string(), via, tier));
        }
        true
    }

    /// Queue the parked addresses an anchor is near now; true when there were any. Repeated until none is, a run
    /// reaches the start list a Ghidra round after round would, and a second round adds nothing.
    fn unpark(&mut self, sc: &Scan) -> bool {
        let now: Vec<u32> = self.parked.keys().copied().filter(|v| sc.near_start(*v, &self.anchors)).collect();
        for v in &now {
            let Some(edges) = self.parked.remove(v) else { continue };
            for (i, (from, root, via, tier)) in edges.into_iter().enumerate() {
                if i == 0 {
                    self.add(from, *v, &root, via, tier);
                } else {
                    self.record(from, *v, &via);
                }
            }
        }
        !now.is_empty()
    }

    /// Record the edge `from` -> `to` that `via` names, whether or not `to` is new.
    fn record(&mut self, from: u32, to: u32, via: &str) {
        self.edges.push(Edge { from, to, kind: edge_kind(via).unwrap_or("unknown"), site: via_site(via), phase2: self.phase2 });
    }

    /// The walk saw the edge `from` -> `va`: record it, then queue `va` (see [`State::enqueue`]).
    fn add(&mut self, from: u32, va: u32, root: &str, via: String, tier: u8) {
        self.record(from, va, &via);
        self.enqueue(va, root, via, tier);
    }

    /// Queue `va`. A function already queued by a weaker edge is moved to the stronger one's place and
    /// attribution; one already walked is left alone.
    fn enqueue(&mut self, va: u32, root: &str, via: String, tier: u8) {
        if self.done.contains(&va) {
            return;
        }
        if let Some(&(t, s)) = self.pending.get(&va) {
            if t <= tier {
                return;
            }
            self.queue.remove(&(t, s, va));
        }
        self.seq += 1;
        self.queue.insert((tier, self.seq, va));
        self.pending.insert(va, (tier, self.seq));
        if self.phase2 && !self.reached.contains_key(&va) && !self.ext.contains_key(&va) {
            self.p2.insert(va);
        }
        let r = Reach { root: root.to_string(), via };
        if self.inp.functions.contains_key(&va) {
            self.reached.insert(va, r);
        } else {
            self.ext.insert(va, r);
            if self.inp.scan.as_deref().is_some_and(|sc| sc.in_text(va)) {
                self.anchors.insert(va);
            }
        }
    }
}

/// The data object at `obj`, named by the instruction at `site` of function `by`, goes live: every aligned
/// dword of its extent that is a function start is an edge, one that points into data makes that object live too.
fn make_live(st: &mut State, sc: &Scan, obj: u32, by: u32, site: u32, root: &str) {
    // Each entry: the object, the object that held its pointer (`parent`), whether a FuncInfo chain is above it, and the
    // edge that names it (from the node that holds the pointer, the attribution). A reference is an edge even when the
    // object is live already, so every function that names an object is recorded.
    let mut stack: Vec<(u32, Option<u32>, bool, u32, String)> = vec![(obj, None, false, by, format!("object 0x{obj:08x} via 0x{by:08x} @0x{site:08x}"))];
    while let Some((o, parent, eh_in, link_from, link_via)) = stack.pop() {
        let extent = sc.data.extent(&sc.code, o);
        st.record(link_from, extent.map_or(o, |(s, _)| s), &link_via);
        if st.live.contains_key(&o) {
            continue;
        }
        let Some((start, end)) = extent else { continue };
        if start != o && st.live.contains_key(&start) {
            continue;
        }
        st.live.insert(o, by);
        st.live.insert(start, by);
        if !st.phase2 {
            st.objects.insert(start, end);
        }
        let declared = st.inp.declared.iter().find(|d| d.0 == start).map(|d| d.2.clone());
        let eh = eh_in || sc.code.u32_at(start).is_some_and(|m| (0x1993_0520..=0x1993_0522).contains(&m));
        if eh && !eh_in {
            st.eh_funcinfo += 1;
        }
        let first = start.next_multiple_of(4);
        let words: Vec<(u32, u32)> = (0..end.saturating_sub(first) / 4).filter_map(|k| sc.code.u32_at(first + 4 * k).map(|v| (first - start + 4 * k, v))).collect();
        for (off, v) in words {
            let tier = if parent.is_none() { TIER_TABLE } else { TIER_CHAIN };
            let from = parent.map_or(String::new(), |p| format!(" from 0x{p:08x}"));
            if let (Some(label), true) = (&declared, v != 0) {
                // Every non-null entry of a declared table is a start, whatever its shape.
                if sc.code.is_exec(v) {
                    st.add(start, v, root, format!("declared-table 0x{o:08x}+0x{off:x} {label} via 0x{by:08x} @0x{site:08x}"), tier);
                } else {
                    st.declared_skipped.push((start + off, v));
                }
            } else if st.inp.functions.contains_key(&v) {
                if st.inp.luareg_slots.contains(&(start + off)) {
                    continue;
                }
                let kind = if eh {
                    "eh-funclet"
                } else if parent.is_some() {
                    "data-chain"
                } else {
                    "table"
                };
                st.add(start, v, root, format!("{kind} 0x{o:08x}+0x{off:x}{from} via 0x{by:08x} @0x{site:08x}"), tier);
            } else if sc.code.is_data(v) {
                stack.push((v, Some(o), eh, start, format!("object-chain 0x{o:08x}+0x{off:x}")));
            } else if sc.code_pointers {
                let kind = if eh {
                    "eh-funclet-code"
                } else if parent.is_some() {
                    "data-chain-code"
                } else {
                    "table-code"
                };
                st.code_start(sc, start, v, root, format!("{kind} 0x{o:08x}+0x{off:x}{from} via 0x{by:08x} @0x{site:08x}"), tier);
            }
        }
    }
}

/// Walk from the roots, with no code read from a dump.
pub fn walk(inp: &Inputs) -> Outcome {
    walk_with(inp, &mut |_| None)
}

/// Walk from the roots. `bodies(va)` answers what the code at `va` read from a memory dump holds, or `None`
/// when no dump holds it. It is asked for every reached address whose body the image scan does not read: a
/// function outside `.text` (SecuROM's relocated bodies, which Ghidra cuts at the return-address idiom) and
/// an address with no function outside `.text`.
///
/// An address in `.text` is read from the image (`Inputs::scan`): its calls and jumps are `call`/`jmp` edges,
/// an operand that is a function start is `takes-address`, an operand into data makes that data object live
/// (`table`, `data-chain`, `eh-funclet`, `luareg-table`). A function is attributed to the
/// strongest edge that reaches it (call, then takes-address, table, data-chain).
pub fn walk_with(inp: &Inputs, bodies: &mut dyn FnMut(u32) -> Option<Body>) -> Outcome {
    let mut out = Outcome::default();
    // slot addr -> (class, slot index, fn, vtable addr)
    let mut slot_fn: HashMap<u32, (String, u32, u32, u32)> = HashMap::new();
    let mut by_class: HashMap<&str, Vec<u32>> = HashMap::new();
    for v in inp.vtables.values() {
        by_class.entry(v.class.as_str()).or_default().push(v.addr);
        for &(s, f) in &v.slots {
            slot_fn.insert(v.addr + 4 * s, (v.class.clone(), s, f, v.addr));
        }
    }

    // The in-image stub of each import: a call `ext:DLL!name` runs the thunk whose target is that import.
    let mut import_stubs: HashMap<&str, Vec<u32>> = HashMap::new();
    for f in inp.functions.values() {
        if let Some(i) = &f.thunk_import {
            import_stubs.entry(i.as_str()).or_default().push(f.va);
        }
    }

    let mut st = State {
        inp,
        reached: BTreeMap::new(),
        ext: BTreeMap::new(),
        queue: BTreeSet::new(),
        pending: HashMap::new(),
        done: HashSet::new(),
        seq: 0,
        live: BTreeMap::new(),
        eh_funcinfo: 0,
        phase2: false,
        p2: HashSet::new(),
        anchors: BTreeSet::new(),
        parked: BTreeMap::new(),
        declared_skipped: Vec::new(),
        edges: Vec::new(),
        objects: BTreeMap::new(),
    };
    let scan = inp.scan.as_deref();
    // The block of the entry function is the program's own code; its functions are decoded from the image up front.
    let text_block = inp.text_block.as_str();
    for (label, va) in &inp.roots {
        if !inp.functions.contains_key(va) {
            out.roots_missing.push((label.clone(), *va));
        }
        st.enqueue(*va, label, "root".to_string(), TIER_CALL);
    }

    let mut live_first: BTreeMap<u32, u32> = BTreeMap::new();
    let mut eh_first = 0;
    loop {
        let Some((_, _, va)) = st.queue.pop_first() else {
            if scan.is_some_and(|sc| st.unpark(sc)) {
                continue;
            }
            if st.phase2 {
                break;
            }
            // The roots' walk is done. A second walk starts from the luareg functions it did not reach.
            live_first = st.live.clone();
            eh_first = st.eh_funcinfo;
            st.phase2 = true;
            for &f in &inp.luareg {
                st.enqueue(f, "lua-registered", "lua-registered".to_string(), TIER_CALL);
            }
            continue;
        };
        st.pending.remove(&va);
        st.done.insert(va);
        let Some(root) = st.reached.get(&va).or_else(|| st.ext.get(&va)).map(|r| r.root.clone()) else { continue };
        let f = inp.functions.get(&va);
        // The code of this address: decoded from the image in `.text`, else listed from a dump.
        let mut owned: Option<Operands> = None;
        let mut listed: Vec<(u32, u32)> = Vec::new();
        let in_text = scan.is_some_and(|s| s.code.is_exec(va));
        if let (Some(sc), true) = (scan, in_text) {
            if !sc.ops.contains_key(&va) {
                let o = decode_function(&sc.code, va, &|a| inp.functions.contains_key(&a));
                out.external_ops.insert(va, o.clone());
                owned = Some(o);
            }
        } else if f.is_none_or(|f| f.block != text_block) {
            match bodies(va) {
                Some(b) => {
                    out.bodies_read += 1;
                    for (c, site) in b.edges.into_iter().filter(|e| e.0 != va) {
                        st.add(va, c, &root, format!("body 0x{va:08x} @0x{site:08x}"), TIER_CALL);
                    }
                    listed = b.values;
                }
                None => out.bodies_unread.push(va),
            }
        }
        let decoded: Option<&Operands> = match (scan, in_text) {
            (Some(sc), true) => owned.as_ref().or_else(|| sc.ops.get(&va)),
            _ => None,
        };
        if let (Some(o), Some(sc)) = (decoded, scan) {
            out.decode_invalid += o.invalid as usize;
            out.scalar_operands += o.scalars.iter().filter(|s| sc.code.is_data(s.1)).count();
            out.switch_tables += o.switch_tables as usize;
            for &(site, t) in &o.calls {
                if t != va && sc.code.mapped(t) {
                    st.add(va, t, &root, format!("call 0x{va:08x} @0x{site:08x}"), TIER_CALL);
                }
            }
            for &(site, t) in o.jumps.iter().chain(&o.strays) {
                if t != va && sc.code.mapped(t) {
                    st.add(va, t, &root, format!("jmp 0x{va:08x} @0x{site:08x}"), TIER_CALL);
                }
            }
            // The code after a `push R; jmp X` call is part of this body unless the export starts a function there.
            for &(site, r) in &o.returns {
                if r != va && sc.code.mapped(r) {
                    st.add(va, r, &root, format!("return 0x{va:08x} @0x{site:08x}"), TIER_CALL);
                }
            }
            // A `jmp [slot]` (a SecuROM thunk is one): the slot's word in the image, and the words the running game wrote there.
            for &(site, slot) in &o.slots {
                let image_word = sc.code.u32_at(slot).filter(|w| sc.code.is_exec(*w));
                if let Some(w) = image_word {
                    st.add(va, w, &root, format!("slot 0x{va:08x} [0x{slot:08x}] @0x{site:08x}"), TIER_CALL);
                }
                let mut words: Vec<u32> = image_word.into_iter().collect();
                for i in 0..sc.runtime.len() {
                    if let Some(w) = sc.runtime_u32(i, slot).filter(|w| sc.code.is_exec(*w) && Some(*w) != image_word) {
                        st.add(va, w, &root, format!("slot-runtime 0x{va:08x} [0x{slot:08x}] @0x{site:08x}"), TIER_CALL);
                        words.push(w);
                    }
                }
                // A slot whose every word is a stub (or none is code) leaves the function's body unread.
                if !words.is_empty() {
                    let native = words.iter().any(|w| !sc.is_stub_at(*w));
                    if !native {
                        out.unread_slots.insert(va, (site, slot, words.len()));
                    }
                }
            }
        }
        let values: &[(u32, u32)] = match decoded {
            Some(o) => &o.values,
            None => &listed,
        };
        for &(site, v) in values {
            if v != va && inp.functions.contains_key(&v) {
                st.add(va, v, &root, format!("takes-address 0x{va:08x} @0x{site:08x}"), TIER_ADDRESS);
            } else if let Some(sc) = scan {
                if sc.code.is_data(v) {
                    make_live(&mut st, sc, v, va, site, &root);
                } else if v != va && sc.code_pointers && decoded.is_some_and(|o| o.imms.contains(&(site, v))) && st.code_start(sc, va, v, &root, format!("takes-address-code 0x{va:08x} @0x{site:08x}"), TIER_ADDRESS) {
                } else if sc.code.is_exec(v) {
                    out.code_values_not_starts += 1;
                }
            }
        }
        let Some(f) = f else { continue };
        if f.no_decomp {
            out.no_decomp_reached += 1;
        }
        out.unresolved_calls += f.unresolved as usize;
        if let Some(t) = f.thunk_target {
            st.add(va, t, &root, format!("thunk 0x{va:08x}"), TIER_CALL);
        }
        for &c in &f.callees {
            // The export lists a call through a thunk as a call to the thunk's target.
            let covered = |e: &(u32, u32)| e.1 == c || inp.functions.get(&e.1).is_some_and(|g| g.thunk_target == Some(c));
            if decoded.is_some_and(|o| !o.calls.iter().chain(&o.jumps).chain(&o.strays).any(covered)) {
                out.export_only_calls += 1;
                if out.export_only_sample.len() < 60 {
                    out.export_only_sample.push((va, c));
                }
            }
            st.add(va, c, &root, format!("call 0x{va:08x}"), TIER_CALL);
        }
        for i in &f.imports {
            for &t in import_stubs.get(i.as_str()).into_iter().flatten() {
                st.add(va, t, &root, format!("import {i} via 0x{va:08x}"), TIER_CALL);
            }
        }
        // A call through a vtable slot or a name-table slot runs through that table: the table is a node of its own.
        for &s in &f.indirect {
            if let Some((class, slot, target, vtable)) = slot_fn.get(&s) {
                st.record(va, *vtable, &format!("vtable-ref {class} 0x{vtable:08x} via 0x{va:08x}"));
                st.add(*vtable, *target, &root, format!("vtable-slot {class} {slot} via 0x{va:08x}"), TIER_CALL);
            } else if let Some(&target) = inp.table_slots.get(&s) {
                st.record(va, s, &format!("table-ref 0x{s:08x} via 0x{va:08x}"));
                st.add(s, target, &root, format!("table-slot 0x{s:08x} via 0x{va:08x}"), TIER_CALL);
            } else {
                out.unresolved_indirect += 1;
            }
        }
        if let Some(bodies) = inp.census.get(&va) {
            for &b in bodies {
                st.add(va, b, &root, format!("slot-body 0x{va:08x}"), TIER_CALL);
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
                // Every function that refers to a vtable is an edge to it; its slots are walked once, with the first.
                st.record(va, v, &format!("vtable-ref {} 0x{v:08x} via 0x{va:08x}", inp.vtables[&v].class));
                if out.live_vtables.contains_key(&v) {
                    continue;
                }
                out.live_vtables.insert(v, va);
                let t = &inp.vtables[&v];
                for &(s, target) in &t.slots {
                    st.add(v, target, &root, format!("vtable-live {} 0x{v:08x} slot {s} by 0x{va:08x}", t.class), TIER_TABLE);
                }
            }
        }
    }
    let State { mut reached, ext, p2, declared_skipped: st_declared_skipped, edges, objects, .. } = st;
    out.objects = objects;
    let (below_ext, ext): (BTreeMap<u32, Reach>, BTreeMap<u32, Reach>) = ext.into_iter().partition(|(va, _)| p2.contains(va));
    out.external = ext;
    out.external_below = below_ext;
    out.declared_skipped = st_declared_skipped;
    out.edges = edges;
    out.live_objects = live_first;
    out.eh_funcinfo = eh_first;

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
    if let Some(sc) = scan {
        for (&f, refs) in &sc.refs {
            for r in refs {
                match r.kind {
                    RefKind::Operand => held.entry(f).or_default().push(format!("operand @0x{:08x} in 0x{:08x}", r.site, r.owner)),
                    RefKind::Dword => held.entry(f).or_default().push(format!("dword @0x{:08x} in object 0x{:08x}", r.site, r.owner)),
                    _ => {}
                }
            }
        }
    }
    for &va in inp.functions.keys() {
        let c = match reached.remove(&va) {
            Some(r) if !p2.contains(&va) => Class::Reached(r),
            Some(r) if inp.luareg.contains(&va) => Class::LuaRegistered(r),
            Some(r) => Class::BelowLuaRegistered(r),
            None => match held.remove(&va) {
                Some(mut h) => {
                    h.truncate(8);
                    Class::AddressTaken(h)
                }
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

/// A `match` output (`<a>__<b>.tsv`): function of image `a` -> function of image `b`.
pub fn parse_pairs(text: &str, what: &str) -> Result<BTreeMap<u32, u32>, Error> {
    let mut out = BTreeMap::new();
    for (i, l) in text.lines().enumerate().skip(1) {
        let c: Vec<&str> = l.split('\t').collect();
        let a = c.first().copied().and_then(hex).ok_or_else(|| Error::new(format!("{what} line {}: {:?}", i + 1, c.first())))?;
        let b = c.get(1).copied().and_then(hex).ok_or_else(|| Error::new(format!("{what} line {}: {:?}", i + 1, c.get(1))))?;
        out.entry(a).or_insert(b);
    }
    Ok(out)
}

/// `map` keyed by the other image's addresses, carried through `pairs`; where two keys pair to one address the
/// lowest key wins. Keys with no pair are dropped; the count of those is returned.
pub fn carry<V: Clone>(map: &HashMap<u32, V>, pairs: &BTreeMap<u32, u32>) -> (HashMap<u32, V>, usize) {
    let mut keys: Vec<u32> = map.keys().copied().collect();
    keys.sort_unstable();
    let (mut out, mut dropped) = (HashMap::new(), 0);
    for k in keys {
        match pairs.get(&k) {
            Some(b) => {
                out.entry(*b).or_insert_with(|| map[&k].clone());
            }
            None => dropped += 1,
        }
    }
    (out, dropped)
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
    /// The references to it in the image's bytes (up to 8): kind, site, holder and its state.
    pub bytes: String,
}

/// What the image's bytes hold of `va`: `(kind, site, owner)`, from the decoded code and every aligned or
/// unaligned occurrence of its address in a section.
pub fn byte_refs(inp: &Inputs, va: u32) -> Vec<crate::reachscan::Ref> {
    match inp.scan.as_deref() {
        Some(sc) => match sc.refs.get(&va) {
            Some(r) => r.clone(),
            None => sc.refs_to(va),
        },
        None => Vec::new(),
    }
}

/// `byte_refs` written for a reader: each reference with its holder's class or its object's state.
pub fn describe_refs(inp: &Inputs, out: &Outcome, va: u32, patterns: bool) -> String {
    let refs = byte_refs(inp, va);
    let mut parts: Vec<String> = Vec::new();
    for r in refs.iter().take(8) {
        let kind = match r.kind {
            RefKind::Call => "call",
            RefKind::Jump => "jmp",
            RefKind::Operand => "operand",
            RefKind::Dword => "dword",
            RefKind::Window => "window",
        };
        let state = match r.kind {
            RefKind::Dword | RefKind::Window => match out.live_objects.contains_key(&r.owner) {
                true => format!("object 0x{:08x} live", r.owner),
                false => format!("object 0x{:08x} not live", r.owner),
            },
            _ => format!("in 0x{:08x} {}", r.owner, out.class.get(&r.owner).map_or("(no function)", |c| c.name())),
        };
        parts.push(format!("{kind} @0x{:08x} {state}", r.site));
    }
    if let (true, Some(sc)) = (patterns, inp.scan.as_deref()) {
        let starts: BTreeSet<u32> = inp.functions.keys().copied().collect();
        for (site, f, _) in sc.rel_sites(va, &starts).into_iter().filter(|r| !r.2).take(6) {
            // The code block the site is in: the nearest start-looking address before it.
            let block = (0..0x4000u32).map(|d| site - d).find(|a| sc.looks_like_start(*a));
            let held = block.map(|b| {
                sc.refs_to(b).len() + sc.rel_sites(b, &starts).len()
            });
            let thunk = [Some(f), block].into_iter().flatten().find_map(|g| out.unread_slots.get(&g).map(|u| (g, *u)));
            parts.push(format!(
                "rel32 pattern @0x{site:08x} after function 0x{f:08x}, no instruction decoded there; its code block starts at {} with {} references in the bytes{}",
                block.map_or("-".to_string(), |b| format!("0x{b:08x}")),
                held.map_or("-".to_string(), |h| h.to_string()),
                thunk.map_or(String::new(), |(g, (s, slot, n))| format!("; 0x{g:08x} is a `jmp [0x{slot:08x}]` thunk (@0x{s:08x}) whose slot holds only stubs in the image and every runtime image ({n} code words seen): the body behind it is in no capture"))
            ));
        }
    }
    if parts.is_empty() {
        "none".to_string()
    } else {
        parts.join("; ")
    }
}

/// The function an edge came from: the `via 0x…` or `by 0x…` address, else the first address of the `via`.
fn via_origin(via: &str) -> Option<u32> {
    let at = via.find(" via 0x").map(|i| i + 5).or_else(|| via.find(" by 0x").map(|i| i + 4)).or_else(|| via.find(" 0x").map(|i| i + 1))?;
    u32::from_str_radix(via.get(at + 2..at + 10)?, 16).ok()
}

/// The chain of `via`s from `va` back to a root or to a `lua-registered` seed, nearest first.
pub fn chain(out: &Outcome, va: u32) -> String {
    let mut parts = Vec::new();
    let mut cur = va;
    for _ in 0..40 {
        let r = match out.class.get(&cur) {
            Some(Class::Reached(r) | Class::LuaRegistered(r) | Class::BelowLuaRegistered(r)) => r,
            _ => match out.external.get(&cur).or_else(|| out.external_below.get(&cur)) {
                Some(r) => r,
                None => break,
            },
        };
        parts.push(format!("0x{cur:08x} <- {}", r.via));
        if r.via == "root" || r.via == "lua-registered" {
            break;
        }
        match via_origin(&r.via) {
            Some(n) if n != cur => cur = n,
            _ => break,
        }
    }
    parts.join(" | ")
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
                return Hole { va, name: "-".into(), calls, class: None, cause: "not-a-function".into(), what_would_reach_it: "an address with no function in the export: a function Ghidra did not make, or an address inside one".into(), head: true, bytes: describe_refs(inp, out, va, true) };
            };
            let c = &out.class[&va];
            if matches!(c, Class::LuaRegistered(_) | Class::BelowLuaRegistered(_)) {
                return Hole { va, name: f.name.clone(), calls, class: Some(c.name()), cause: c.name().to_string(), what_would_reach_it: format!("chain: {}", chain(out, va)), head: true, bytes: describe_refs(inp, out, va, false) };
            }
            let reached = |c: &u32| matches!(out.class.get(c), Some(Class::Reached(_)));
            let show = |c: &u32| {
                let cls = out.class.get(c).map_or("not-a-function", |x| x.name());
                format!("0x{c:08x} ({cls}, ran {})", hits.get(c).copied().unwrap_or(0))
            };
            let refs = byte_refs(inp, va);
            let mut seen_callers = BTreeSet::new();
            let callers: Vec<u32> = f
                .callers
                .iter()
                .copied()
                .chain(refs.iter().filter(|r| matches!(r.kind, RefKind::Call | RefKind::Jump)).map(|r| r.owner))
                .filter(|c| seen_callers.insert(*c))
                .collect();
            let (rc, uc): (Vec<u32>, Vec<u32>) = callers.iter().partition(|c| reached(c));
            let takers: Vec<u32> = refs.iter().filter(|r| r.kind == RefKind::Operand).map(|r| r.owner).collect();
            let dword_live = refs.iter().any(|r| r.kind == RefKind::Dword && out.live_objects.contains_key(&r.owner));
            let dword_dead = refs.iter().any(|r| r.kind == RefKind::Dword && !out.live_objects.contains_key(&r.owner));
            let mut cause = Vec::new();
            let mut why = Vec::new();
            if !rc.is_empty() || takers.iter().any(reached) || dword_live {
                cause.push("edge-missed");
                why.push(format!("reached caller(s) {} call it, or a reached function/object holds it, by an edge the walk does not follow", rc.iter().map(show).collect::<Vec<_>>().join(" ")));
            }
            if let Class::AddressTaken(h) = c {
                if h.iter().any(|h| h.starts_with("vtable ") || h.starts_with("table slot") || h == "luareg") {
                    cause.push("held-by-data");
                }
                for h in h {
                    if let Some(rest) = h.strip_prefix("vtable ") {
                        why.push(format!("a reached function referring to the vtable {rest}"));
                    } else {
                        why.push(format!("a root or edge reaching its holder: {h}"));
                    }
                }
            }
            if dword_dead {
                cause.push("held-by-dead-object");
                why.push("code naming the data object that holds its address".into());
            }
            if !takers.is_empty() && !takers.iter().any(reached) {
                cause.push("taken-by-unreached");
                why.push(format!("one of the functions that take its address reached: {}", takers.iter().take(6).map(show).collect::<Vec<_>>().join(" ")));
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
            Hole { va, name: f.name.clone(), calls, class: Some(c.name()), cause: cause.join("+"), what_would_reach_it: why.join("; "), head, bytes: describe_refs(inp, out, va, true) }
        })
        .collect()
}

/// A function the walk did not reach whose address the bytes hold, and why the holder is not live.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Residue {
    pub va: u32,
    pub block: String,
    pub class: &'static str,
    /// `;`-joined, sorted: `called-by-unreached`, `taken-by-unreached`, `object-named-by-unreached-code`,
    /// `object-held-by-dead-object`, `object-unnamed`, each with `(rtti vtable)` for a vtable; and
    /// `edge-missed-…` where a reached function or live object holds it (the walk is wrong there).
    pub cause: String,
    pub holders: String,
}

/// The unreached functions that a decoded call, an operand or a data dword holds, grouped by cause.
pub fn residue(inp: &Inputs, out: &Outcome) -> Vec<Residue> {
    let Some(sc) = inp.scan.as_deref() else { return Vec::new() };
    let operand_named: HashSet<u32> = sc.ops.values().flat_map(|o| o.values.iter().map(|v| v.1)).collect();
    let mut dword_named: HashSet<u32> = HashSet::new();
    for s in sc.code.secs.iter().filter(|s| !s.exec) {
        for w in s.bytes.as_chunks::<4>().0 {
            let v = u32::from_le_bytes(*w);
            if sc.code.is_data(v) {
                dword_named.insert(v);
            }
        }
    }
    let vtable_at: HashSet<u32> = inp.vtables.keys().copied().collect();
    let reached = |c: &u32| out.class.get(c).is_some_and(Class::is_walked);
    let mut rows = Vec::new();
    for (&va, f) in &inp.functions {
        if reached(&va) {
            continue;
        }
        let Some(refs) = sc.refs.get(&va) else { continue };
        let mut causes: BTreeSet<String> = BTreeSet::new();
        for r in refs {
            let c = match r.kind {
                RefKind::Call | RefKind::Jump => {
                    if reached(&r.owner) {
                        "edge-missed-call"
                    } else {
                        "called-by-unreached"
                    }
                }
                RefKind::Operand => {
                    if reached(&r.owner) {
                        "edge-missed-operand"
                    } else {
                        "taken-by-unreached"
                    }
                }
                RefKind::Dword | RefKind::Window => {
                    let vt = if vtable_at.contains(&r.owner) { " (rtti vtable)" } else { "" };
                    if out.live_objects.contains_key(&r.owner) {
                        causes.insert("edge-missed-live-object".to_string());
                        continue;
                    } else if operand_named.contains(&r.owner) {
                        causes.insert(format!("object-named-by-unreached-code{vt}"));
                        continue;
                    } else if dword_named.contains(&r.owner) {
                        causes.insert(format!("object-held-by-dead-object{vt}"));
                        continue;
                    }
                    causes.insert(format!("object-unnamed{vt}"));
                    continue;
                }
            };
            causes.insert(c.to_string());
        }
        rows.push(Residue {
            va,
            block: f.block.clone(),
            class: out.class[&va].name(),
            cause: causes.into_iter().collect::<Vec<_>>().join("; "),
            holders: describe_refs(inp, out, va, false),
        });
    }
    rows
}

/// A node of the unreached graph with nothing pointing at it: no decoded call, jump or operand, no data
/// dword, no export caller record. Everything the walk did not reach is below one of these (or in a cycle
/// none of them enter).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    /// `function` or `object` (a data object nothing names and no dword points to).
    pub kind: &'static str,
    pub va: u32,
    /// The block of a function, the section of an object.
    pub place: String,
    /// Export functions reachable from it through unreached nodes (itself included when it is one).
    pub below: usize,
}

/// The heads of the unreached graph, most dependents first, and how many unreached export functions lie in
/// a cycle no head enters.
pub fn frontier(inp: &Inputs, out: &Outcome) -> (Vec<Head>, usize) {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
    enum N {
        F(u32),
        O(u32),
    }
    let Some(sc) = inp.scan.as_deref() else { return (Vec::new(), 0) };
    let reached = |c: &u32| out.class.get(c).is_some_and(Class::is_walked);
    let mut edges: HashMap<N, Vec<N>> = HashMap::new();
    let mut has_pred: HashSet<N> = HashSet::new();
    let mut nodes: BTreeSet<N> = BTreeSet::new();
    for (&va, f) in &inp.functions {
        if reached(&va) {
            continue;
        }
        nodes.insert(N::F(va));
        let mut to: Vec<N> = Vec::new();
        if let Some(o) = sc.ops.get(&va) {
            to.extend(o.calls.iter().chain(&o.jumps).map(|e| e.1).filter(|t| inp.functions.contains_key(t)).map(N::F));
            for &(_, v) in &o.values {
                if v != va && inp.functions.contains_key(&v) {
                    to.push(N::F(v));
                } else if sc.code.is_data(v) {
                    to.push(N::O(v));
                }
            }
        }
        // A caller record whose site is in no function of the export has no node here.
        if f.caller_sites as usize > f.callers.len() || inp.luareg.contains(&va) {
            has_pred.insert(N::F(va));
        }
        edges.insert(N::F(va), to);
    }
    // The export's caller lists are edges too (callers outside `.text` are not decoded).
    for (&va, f) in &inp.functions {
        if reached(&va) {
            continue;
        }
        for &c in &f.callers {
            if !reached(&c) && c != va {
                edges.entry(N::F(c)).or_default().push(N::F(va));
            }
        }
    }
    for &o in sc.data.named.iter().filter(|o| !out.live_objects.contains_key(o)) {
        let Some((start, end)) = sc.data.extent(&sc.code, o) else { continue };
        let mut to = Vec::new();
        for k in 0..(end - start) / 4 {
            let Some(v) = sc.code.u32_at(start + 4 * k) else { continue };
            if inp.functions.contains_key(&v) {
                to.push(N::F(v));
            } else if sc.code.is_data(v) {
                to.push(N::O(v));
            }
        }
        nodes.insert(N::O(o));
        edges.insert(N::O(o), to);
    }
    for (from, to) in &edges {
        for t in to {
            if t != from {
                has_pred.insert(*t);
            }
        }
    }
    // A function is also held by the tables the export and the rtti know.
    for v in inp.vtables.values() {
        for &(_, f) in &v.slots {
            has_pred.insert(N::F(f));
        }
    }
    for &f in inp.table_slots.values().chain(inp.census.values().flatten()) {
        has_pred.insert(N::F(f));
    }
    let head_nodes: Vec<N> = nodes.iter().copied().filter(|n| !has_pred.contains(n)).collect();
    let mut covered: HashSet<N> = HashSet::new();
    let mut heads = Vec::new();
    for h in head_nodes {
        let mut seen: HashSet<N> = HashSet::new();
        let mut stack = vec![h];
        let mut below = 0;
        while let Some(n) = stack.pop() {
            if !seen.insert(n) {
                continue;
            }
            if matches!(n, N::F(_)) {
                below += 1;
            }
            if let Some(next) = edges.get(&n) {
                stack.extend(next.iter().copied().filter(|t| nodes.contains(t)));
            }
        }
        covered.extend(seen);
        let (kind, va, place) = match h {
            N::F(v) => ("function", v, inp.functions[&v].block.clone()),
            N::O(v) => ("object", v, sc.code.sec(v).map_or("-".to_string(), |s| s.name.clone())),
        };
        heads.push(Head { kind, va, place, below });
    }
    heads.sort_by(|a, b| b.below.cmp(&a.below).then(a.va.cmp(&b.va)));
    let orphans = nodes.iter().filter(|n| matches!(n, N::F(_)) && !covered.contains(n)).count();
    (heads, orphans)
}

/// Counts by kind of [`nofunction_sites`].
pub type SiteCounts = BTreeMap<&'static str, usize>;

/// The export's caller records whose site is in no function, by what the walk made of the code there:
/// `decoded-in-reached-function` (the decoder read the instruction and the callee is still unreached: a
/// bug), `not-decoded-in-reached-function` (the nearest function before the site is reached and the decoder
/// never read the site), `after-unreached-function`, `outside-text`. The second kind lists (site, callee,
/// function) for the first 40.
pub fn nofunction_sites(inp: &Inputs, out: &Outcome) -> (SiteCounts, Vec<(u32, u32, u32)>) {
    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut sample = Vec::new();
    let Some(sc) = inp.scan.as_deref() else { return (counts, sample) };
    for f in inp.functions.values() {
        for &s in &f.nofunction_sites {
            let kind = if !sc.in_text(s) {
                "outside-text"
            } else {
                let ef = inp.functions.range(..=s).next_back().map(|(k, _)| *k);
                let xf = out.external_ops.keys().filter(|k| **k <= s).max().copied();
                let Some(nf) = ef.into_iter().chain(xf).max() else { continue };
                let reached = matches!(out.class.get(&nf), Some(Class::Reached(_))) || out.external.contains_key(&nf);
                let decoded = sc.ops.get(&nf).or_else(|| out.external_ops.get(&nf)).is_some_and(|o| o.calls.iter().chain(&o.jumps).chain(&o.strays).any(|e| e.0 == s));
                match (reached, decoded) {
                    (true, true) => "decoded-in-reached-function",
                    (true, false) => {
                        if sample.len() < 40 {
                            sample.push((s, f.va, nf));
                        }
                        "not-decoded-in-reached-function"
                    }
                    (false, _) => "after-unreached-function",
                }
            };
            *counts.entry(kind).or_default() += 1;
        }
    }
    (counts, sample)
}

/// A reached `.text` address the export has no function at, as a candidate start for Ghidra.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeedRow {
    pub va: u32,
    pub kind: String,
    /// The edge that reached it, in full (names the holder and the site).
    pub via: String,
    /// The byte before it: `int3`, `nop`, `ret`, `ret imm16` or `other 0x..`.
    pub preceded: String,
    /// What the instructions at it end in: `ret`, `jmp`, `invalid` or `long`.
    pub ends: &'static str,
    /// The nearest export function before it and the distance; the function whose body it is inside, if any.
    pub before: String,
    pub inside: Option<u32>,
    /// In the start list; else `not_listed` says why.
    pub listed: bool,
    pub not_listed: String,
}

/// The edge kinds whose addresses go in the start list: a call or jump target, a thunk target and the
/// code-address kinds. `body` addresses are return addresses inside moved bodies; `slot-body` ones are left out
/// (nothing shows a function start there).
const SEED_KINDS: [&str; 7] = ["call", "jmp", "thunk", "takes-address-code", "table-code", "data-chain-code", "declared-table"];

/// The seed rows: every reached `.text` address with no export function, with the evidence for it.
pub fn seeds(inp: &Inputs, out: &Outcome, refused: &BTreeMap<u32, String>) -> Vec<SeedRow> {
    let Some(sc) = inp.scan.as_deref() else { return Vec::new() };
    let mut rows = Vec::new();
    // The bytes every decoded function reads, by start: an address inside another function's code is a label of it.
    let mut spans: Vec<(u32, u32, u32)> = sc.ops.iter().chain(out.external_ops.iter()).flat_map(|(o, ops)| ops.ranges.iter().map(move |r| (r.0, r.1, *o))).collect();
    spans.sort_unstable();
    let mut reach_end = Vec::with_capacity(spans.len());
    let mut m = 0;
    for s in &spans {
        m = m.max(s.1);
        reach_end.push(m);
    }
    let inside_decoded = |va: u32| -> Option<u32> {
        let mut i = spans.partition_point(|s| s.0 <= va);
        while i > 0 && reach_end[i - 1] > va {
            i -= 1;
            let (s, e, o) = spans[i];
            if s <= va && va < e && o != va {
                return Some(o);
            }
        }
        None
    };
    let cond = crate::reachcheck::conditional_targets(sc.ops.iter().chain(out.external_ops.iter()));
    // Every non-null entry of a declared function table is a start by definition.
    let declared_entries: BTreeSet<u32> = inp
        .declared
        .iter()
        .flat_map(|d| (d.0..d.1).step_by(4).filter_map(|a| sc.code.u32_at(a)).filter(|v| *v != 0 && sc.code.is_exec(*v)))
        .collect();
    for (&va, r) in &out.external {
        if !sc.in_text(va) {
            continue;
        }
        let mut kind = r.via.split(' ').next().unwrap_or("").to_string();
        let is_declared = declared_entries.contains(&va);
        if is_declared {
            kind = "declared-table".to_string();
        } else if kind == "jmp" && crate::reachcheck::is_id_stub(sc, va) {
            kind = "securom-id-stub".to_string();
        }
        let prev = sc.code.slice(va - 1, 1).and_then(|b| b.first().copied()).unwrap_or(0);
        let two = sc.code.slice(va - 3, 1).and_then(|b| b.first().copied()).unwrap_or(0);
        let preceded = match prev {
            0xcc => "int3".to_string(),
            0x90 => "nop".to_string(),
            0xc3 => "ret".to_string(),
            _ if two == 0xc2 => "ret imm16".to_string(),
            p => format!("other 0x{p:02x}"),
        };
        let ends = sc.linear_end(va);
        let nearest = inp.functions.range(..va).next_back();
        let before = nearest.map_or("-".to_string(), |(f, g)| format!("0x{f:08x} +0x{:x}", va - f) + &format!(" (size {})", g.size));
        let inside = nearest.filter(|(f, g)| va < **f + g.size).map(|(f, _)| *f).or_else(|| inside_decoded(va));
        let kind_ok = SEED_KINDS.contains(&kind.as_str());
        let flaw = if kind_ok && !is_declared { crate::reachcheck::start_flaw(sc, va, &kind, None, &cond) } else { None };
        let code_kind = kind.ends_with("-code");
        let not_listed = if is_declared {
            if inside.is_some() {
                "inside an export function"
            } else {
                ""
            }
        } else if !kind_ok {
            match kind.as_str() {
                "body" => "body: a return address inside a moved body",
                "slot-body" => "slot-body: the live Ghidra sample found no instruction at either address",
                "securom-id-stub" => "securom-id-stub: `mov [var], id; jmp <securom>`, a code entry and no game function",
                _ => "kind",
            }
        } else if let Some(f) = &flaw {
            f.rule
        } else if !matches!(ends, "ret" | "jmp") {
            "does not decode to a ret or jmp"
        } else if code_kind && ends != "ret" {
            "a code-address kind must end in a ret (both jmp-ending ones sampled had no instruction in Ghidra)"
        } else if kind == "jmp" && !sc.looks_like_start(va) {
            "a jmp target that is no start: a continuation inside a split function (Ghidra refuses these as inside another function)"
        } else if inside.is_some() {
            "inside an export function"
        } else {
            ""
        };
        let not_listed = match refused.get(&va) {
            Some(why) if not_listed.is_empty() => format!("refused by a Ghidra dry run: {why}"),
            _ => not_listed.to_string(),
        };
        rows.push(SeedRow { va, kind, via: r.via.clone(), preceded, ends, before, inside, listed: not_listed.is_empty(), not_listed });
    }
    rows
}

/// Functions nothing references: no decoded call, jump or operand, no data dword, no occurrence of the
/// address bytes anywhere in the image, no caller record in the export, and not a root.
pub fn unreferenced_control(inp: &Inputs, out: &Outcome) -> Vec<u32> {
    let Some(sc) = inp.scan.as_deref() else { return Vec::new() };
    let roots: HashSet<u32> = inp.roots.iter().map(|r| r.1).collect();
    let from_externals: HashSet<u32> = out.external_ops.values().flat_map(|o| o.calls.iter().chain(&o.jumps).map(|e| e.1).chain(o.values.iter().map(|v| v.1))).collect();
    inp.functions
        .values()
        .filter(|f| f.caller_sites == 0 && !sc.refs.contains_key(&f.va) && !sc.windows.contains_key(&f.va) && !roots.contains(&f.va) && !from_externals.contains(&f.va))
        .map(|f| f.va)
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
            Class::Reached(r) | Class::LuaRegistered(r) | Class::BelowLuaRegistered(r) => (r.root.clone(), r.via.clone(), "-".to_string()),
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
    for (&va, r) in &out.external_below {
        let (sys, sub) = system_of(va);
        s.push_str(&format!("0x{va:08x}\t(no function in the export)\tbelow-lua-registered\t{}\t{}\t{sys}\t{sub}\t{}\t-\t-\n", r.root, r.via, port_of(va)));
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
            scan: None,
            text_block: ".text".into(),
            luareg_slots: BTreeSet::new(),
            declared: Vec::new(),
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
            Some(Body { edges: calls.into_iter().chain(returns).collect(), values: Vec::new() })
        });
        assert_eq!(reach(&o, 0x02484c60).via, "thunk 0x004599f0");
        assert_eq!(o.external[&0x02484c86].via, "body 0x02484c60 @0x02484c7c");
        assert_eq!(reach(&o, 0x00631b10).via, "body 0x02484c86 @0x02484caa");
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
        assert_eq!(calls, vec![(0x74b760, 0x2484c66), (0x77a8c0, 0x2484c7c), (0x631b10, 0x2484caa)]);
        assert_eq!(jumps, vec![(0x74b760, 0x2484c66), (0x2484cd0, 0x2484cb9)]);
        // `push 0x2484c86; jmp [0xb05164]` is a call through a slot returning to 0x2484c86; the immediate
        // `push 0x2484c77; jmp 0x74b760` is not (the listing already continues at its return address).
        assert_eq!(returns, vec![(0x2484c86, 0x2484c7c)]);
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
                0x02a30000 => Some(Body { edges: vec![(0x401a90, 0x02a30004)], values: Vec::new() }),
                0x777000 => Some(Body { edges: vec![(0x401aa0, 0x777002), (0x777000, 0x777003)], values: Vec::new() }),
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
        assert_eq!(o.external[&0x401a90].via, "body 0x02a30000 @0x02a30004");
        assert_eq!(o.external[&0x401aa0].via, "body 0x00777000 @0x00777002");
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

    /// A `.text` of 0x6000 bytes at 0x401000 where each `(offset, bytes)` is placed, and a `.rdata` of 0x200
    /// bytes at 0x500000 with `(offset, dword)` entries. The export has one function per `starts` entry.
    fn bytes_fixture(text: &[(usize, Vec<u8>)], rdata: &[(usize, u32)], starts: &[u32], roots: &[u32]) -> Inputs {
        use crate::reachscan::{CodeMap, Sec};
        let mut t = vec![0xccu8; 0x6000];
        for (o, b) in text {
            t[*o..*o + b.len()].copy_from_slice(b);
        }
        let mut r = vec![0u8; 0x200];
        for (o, v) in rdata {
            r[*o..*o + 4].copy_from_slice(&v.to_le_bytes());
        }
        let code = CodeMap {
            secs: vec![
                Sec { name: ".text".into(), start: 0x401000, exec: true, bytes: t },
                Sec { name: ".rdata".into(), start: 0x500000, exec: false, bytes: r },
            ],
        };
        let mut j = vec![r#"{"kind":"image","image_id":"t"}"#.to_string()];
        for s in starts {
            j.push(rec(*s, ".text", &[], "", None, &[]));
        }
        j.push(format!("{{\"kind\":\"end\",\"functions\":{}}}", starts.len()));
        let functions = parse_functions(&j.join("\n"), "fixture").unwrap();
        let set: BTreeSet<u32> = starts.iter().copied().collect();
        let text_funcs: Vec<u32> = starts.to_vec();
        let scan = Scan::build(code, &set, &text_funcs, &[], 0x1000, 0x401000);
        Inputs { functions, roots: roots.iter().map(|r| ("entry".to_string(), *r)).collect(), scan: Some(std::rc::Rc::new(scan)), text_block: ".text".into(), ..Inputs::default() }
    }

    /// `mov eax, imm32; ret`
    fn mov_imm(v: u32) -> Vec<u8> {
        let mut b = vec![0xb8];
        b.extend_from_slice(&v.to_le_bytes());
        b.push(0xc3);
        b
    }

    /// `call rel32` from `at` to `to`, then `ret`.
    fn call_to(at: u32, to: u32) -> Vec<u8> {
        let mut b = vec![0xe8];
        b.extend_from_slice(&to.wrapping_sub(at + 5).to_le_bytes());
        b.push(0xc3);
        b
    }

    #[test]
    fn a_call_in_the_bytes_that_the_export_lacks_is_an_edge_with_its_site() {
        let i = bytes_fixture(&[(0, call_to(0x401000, 0x401100))], &[], &[0x401000, 0x401100], &[0x401000]);
        let o = walk(&i);
        assert_eq!(reach(&o, 0x401100).via, "call 0x00401000 @0x00401000");
    }

    #[test]
    fn an_address_pushed_is_a_takes_address_edge() {
        let mut push = vec![0x68];
        push.extend_from_slice(&0x401100u32.to_le_bytes());
        push.extend_from_slice(&[0x58, 0xc3]); // pop eax; ret
        let i = bytes_fixture(&[(0, push)], &[], &[0x401000, 0x401100], &[0x401000]);
        let o = walk(&i);
        assert_eq!(reach(&o, 0x401100).via, "takes-address 0x00401000 @0x00401000");
    }

    #[test]
    fn a_function_is_attributed_to_the_strongest_edge_whatever_the_order() {
        // 0x401000 takes 0x401200's address, then calls 0x401100, which calls 0x401200.
        let mut a = vec![0x68];
        a.extend_from_slice(&0x401200u32.to_le_bytes());
        a.push(0xe8);
        a.extend_from_slice(&0x401100u32.wrapping_sub(0x401000 + 10).to_le_bytes());
        a.push(0xc3);
        let i = bytes_fixture(&[(0, a), (0x100, call_to(0x401100, 0x401200))], &[], &[0x401000, 0x401100, 0x401200], &[0x401000]);
        let o = walk(&i);
        assert_eq!(reach(&o, 0x401200).via, "call 0x00401100 @0x00401100");
    }

    #[test]
    fn an_operand_naming_a_data_object_reaches_the_functions_it_holds_up_to_the_next_named_address() {
        // The object at 0x500010 holds 0x401100 and 0x401200; 0x500018 is named by another operand, so the
        // object ends there and 0x401200 (at +0x8) is not part of it.
        let i = bytes_fixture(&[(0, mov_imm(0x500010)), (0x20, mov_imm(0x500018))], &[(0x10, 0x401100), (0x14, 0x401300), (0x18, 0x401200)], &[0x401000, 0x401020, 0x401100, 0x401200, 0x401300], &[0x401000]);
        let o = walk(&i);
        assert_eq!(reach(&o, 0x401100).via, "table 0x00500010+0x0 via 0x00401000 @0x00401000");
        assert!(reach(&o, 0x401300).via.starts_with("table 0x00500010+0x4"));
        assert!(matches!(o.class[&0x401200], Class::AddressTaken(_)), "held by the next object, which nothing live names");
        assert!(o.live_objects.contains_key(&0x500010) && !o.live_objects.contains_key(&0x500018));
    }

    #[test]
    fn an_object_named_at_an_unaligned_address_is_read_by_its_aligned_dwords() {
        let i = bytes_fixture(&[(0, mov_imm(0x500012))], &[(0x14, 0x401100)], &[0x401000, 0x401100], &[0x401000]);
        let o = walk(&i);
        assert_eq!(reach(&o, 0x401100).via, "table 0x00500012+0x2 via 0x00401000 @0x00401000");
    }

    #[test]
    fn a_pointer_into_data_in_a_live_object_makes_that_object_live() {
        let i = bytes_fixture(&[(0, mov_imm(0x500010))], &[(0x10, 0x500040), (0x40, 0x401100)], &[0x401000, 0x401100], &[0x401000]);
        let o = walk(&i);
        assert_eq!(reach(&o, 0x401100).via, "data-chain 0x00500040+0x0 from 0x00500010 via 0x00401000 @0x00401000");
    }

    #[test]
    fn a_function_info_chain_reaches_its_funclets_apart_from_other_chains() {
        // FuncInfo at 0x500010: magic, then a pointer to an unwind map at 0x500040 holding a funclet.
        let i = bytes_fixture(&[(0, mov_imm(0x500010))], &[(0x10, 0x1993_0522), (0x14, 0x500040), (0x40, 0x401100)], &[0x401000, 0x401100], &[0x401000]);
        let o = walk(&i);
        assert!(reach(&o, 0x401100).via.starts_with("eh-funclet 0x00500040+0x0 from 0x00500010"));
        assert_eq!(o.eh_funcinfo, 1);
    }

    #[test]
    fn a_function_only_the_luareg_table_holds_is_lua_registered() {
        // The object at 0x500010 holds 0x401100 (a luareg function) and 0x401200 (an ordinary table entry).
        let mut i = bytes_fixture(&[(0, mov_imm(0x500010))], &[(0x10, 0x401100), (0x14, 0x401200)], &[0x401000, 0x401100, 0x401200], &[0x401000]);
        i.luareg.insert(0x401100);
        i.luareg_slots.insert(0x500010);
        let o = walk(&i);
        match &o.class[&0x401100] {
            Class::LuaRegistered(r) => assert_eq!(r.via, "lua-registered"),
            c => panic!("{c:?}"),
        }
        assert!(reach(&o, 0x401200).via.starts_with("table 0x00500010+0x4"));
    }

    #[test]
    fn a_function_only_a_lua_registered_one_leads_to_is_below_it_and_a_hole_lists_the_chain() {
        // Root 0x401000 names the table and calls 0x401300. 0x401100 (luareg) calls 0x401200 and 0x401300.
        let mut root = vec![0xb8];
        root.extend_from_slice(&0x500010u32.to_le_bytes());
        root.push(0xe8);
        root.extend_from_slice(&0x401300u32.wrapping_sub(0x401000 + 10).to_le_bytes());
        root.push(0xc3);
        let mut reg = vec![0xe8];
        reg.extend_from_slice(&0x401200u32.wrapping_sub(0x401100 + 5).to_le_bytes());
        reg.push(0xe8);
        reg.extend_from_slice(&0x401300u32.wrapping_sub(0x401100 + 10).to_le_bytes());
        reg.push(0xc3);
        let mut i = bytes_fixture(&[(0, root), (0x100, reg)], &[(0x10, 0x401100)], &[0x401000, 0x401100, 0x401200, 0x401300], &[0x401000]);
        i.luareg.insert(0x401100);
        i.luareg_slots.insert(0x500010);
        let o = walk(&i);
        assert!(matches!(o.class[&0x401100], Class::LuaRegistered(_)));
        match &o.class[&0x401200] {
            Class::BelowLuaRegistered(r) => assert_eq!(r.via, "call 0x00401100 @0x00401100"),
            c => panic!("{c:?}"),
        }
        assert_eq!(reach(&o, 0x401300).via, "call 0x00401000 @0x00401005", "a function a root's walk reaches stays reached");
        let hits: BTreeMap<u32, u64> = [(0x401200, 3)].into();
        let h = holes(&i, &o, &hits);
        assert_eq!(h[0].cause, "below-lua-registered");
        assert!(h[0].what_would_reach_it.contains("0x00401200 <- call 0x00401100 @0x00401100 | 0x00401100 <- lua-registered"), "{}", h[0].what_would_reach_it);
    }


    #[test]
    fn an_operand_in_a_moved_body_makes_its_object_live() {
        let mut i = bytes_fixture(&[], &[(0x10, 0x401100)], &[0x401000, 0x401100], &[0x401000]);
        // 0x02a30000 is a function of the export outside `.text`, called from 0x401000's bytes.
        let mut j = vec![r#"{"kind":"image","image_id":"t"}"#.to_string()];
        j.push(rec(0x401000, ".text", &[], "", None, &[]));
        j.push(rec(0x401100, ".text", &[], "", None, &[]));
        j.push(rec(0x02a30000, ".securom", &[], "", None, &[]));
        j.push(r#"{"kind":"end","functions":3}"#.to_string());
        i.functions = parse_functions(&j.join("\n"), "fixture").unwrap();
        i.roots = vec![("entry".into(), 0x02a30000)];
        let o = walk_with(&i, &mut |va| (va == 0x02a30000).then(|| Body { edges: Vec::new(), values: vec![(0x02a30004, 0x500010)] }));
        assert_eq!(reach(&o, 0x401100).via, "table 0x00500010+0x0 via 0x02a30000 @0x02a30004");
    }

    #[test]
    fn a_table_entry_at_a_function_start_the_export_lacks_reaches_that_code() {
        // 0x401100 follows a ret at 0x4010ff, is 16-aligned and holds `ret`: a function the export lacks, held
        // in a live table; 0x401181 (unaligned) is not accepted.
        let i = bytes_fixture(&[(0, mov_imm(0x500010)), (0xff, vec![0xc3, 0xc3])], &[(0x10, 0x401100), (0x14, 0x401181)], &[0x401000], &[0x401000]);
        let o = walk(&i);
        assert_eq!(o.external[&0x401100].via, "table-code 0x00500010+0x0 via 0x00401000 @0x00401000");
        assert!(!o.external.contains_key(&0x401181));
    }

    #[test]
    fn starts_that_pass_the_rule_are_walked_in_the_run_and_reach_what_their_bodies_name() {
        // The root names the table at 0x500010 holding 0x403100 (more than 0x2000 bytes from every export
        // function; named first, so it waits), 0x401100 (near the root) and 0x401181 (unaligned: no start).
        // 0x403100's body names the table at 0x500050 holding 0x405100, which is 0x2000 from 0x403100 only.
        // 0x401181's body would name the table at 0x500070 holding 0x401400; it is no start and is not walked.
        let i = bytes_fixture(
            &[(0, mov_imm(0x500010)), (0x100, vec![0xc3]), (0x1ff, vec![0xc3, 0xc3]), (0x2100, mov_imm(0x500050)), (0x4100, vec![0xc3]), (0x181, mov_imm(0x500070)), (0x3ff, vec![0xc3, 0xc3])],
            &[(0x10, 0x403100), (0x14, 0x401100), (0x18, 0x401181), (0x50, 0x405100), (0x70, 0x401400), (0x100, 0x500070)],
            &[0x401000],
            &[0x401000],
        );
        let o = walk(&i);
        assert_eq!(o.external[&0x401100].via, "table-code 0x00500010+0x4 via 0x00401000 @0x00401000");
        assert_eq!(o.external[&0x403100].via, "table-code 0x00500010+0x0 via 0x00401000 @0x00401000");
        assert_eq!(o.external[&0x405100].via, "table-code 0x00500050+0x0 via 0x00403100 @0x00403100");
        assert!(!o.external.contains_key(&0x401181), "a refused candidate is not walked");
        assert!(!o.external.contains_key(&0x401400) && !o.live_objects.contains_key(&0x500070));
    }

    #[test]
    fn a_declared_function_table_makes_every_non_null_entry_a_start_whatever_its_shape() {
        // The root names the table at 0x500010 (declared 0x500010..0x500020): 0x401103 (unaligned, no padding before it),
        // 0, 0x401200 (an export function), 0x401301. Something else names 0x500014 (a false address).
        let mut i = bytes_fixture(
            &[(0, mov_imm(0x500010)), (0x103, vec![0xc3]), (0x301, vec![0xc3])],
            &[(0x10, 0x401103), (0x14, 0), (0x18, 0x401200), (0x1c, 0x401301), (0x100, 0x500014)],
            &[0x401000, 0x401200],
            &[0x401000],
        );
        i.declared = vec![(0x500010, 0x500020, "static_init".to_string())];
        let mut sc = (*i.scan.clone().unwrap()).clone();
        sc.declare(&i.declared);
        i.scan = Some(std::rc::Rc::new(sc));
        let o = walk(&i);
        assert_eq!(o.external[&0x401103].via, "declared-table 0x00500010+0x0 static_init via 0x00401000 @0x00401000");
        assert_eq!(o.external[&0x401301].via, "declared-table 0x00500010+0xc static_init via 0x00401000 @0x00401000");
        assert!(reach(&o, 0x401200).via.starts_with("declared-table 0x00500010+0x8"));
        // The same table not declared: the unaligned entries are no starts.
        let mut j = bytes_fixture(&[(0, mov_imm(0x500010)), (0x103, vec![0xc3]), (0x301, vec![0xc3])], &[(0x10, 0x401103), (0x1c, 0x401301)], &[0x401000], &[0x401000]);
        j.declared = Vec::new();
        assert!(walk(&j).external.is_empty());
        let rows = seeds(&i, &o, &BTreeMap::new());
        let by = |va: u32| rows.iter().find(|r| r.va == va).unwrap();
        assert!(by(0x401103).listed && by(0x401103).kind == "declared-table", "listed with no shape test");
    }

    #[test]
    fn code_at_an_address_the_export_lacks_is_decoded_and_its_calls_followed() {
        let mut i = bytes_fixture(&[(0, call_to(0x401000, 0x401100)), (0x100, call_to(0x401100, 0x401200))], &[], &[0x401000, 0x401200], &[0x401000]);
        i.functions.get_mut(&0x401200).unwrap().block = ".text".into();
        let o = walk(&i);
        assert_eq!(o.external[&0x401100].via, "call 0x00401000 @0x00401000");
        assert_eq!(reach(&o, 0x401200).via, "call 0x00401100 @0x00401100");
    }

    #[test]
    fn the_start_list_holds_call_targets_and_code_addresses_that_end_in_a_ret() {
        // The root calls 0x401100 and names the table at 0x500010 holding 0x401200 (a stub ending in `jmp`) and
        // 0x401300 (`ret`); both are 16-aligned after a `ret`. 0x401100 is inside no export function.
        let mut root = call_to(0x401000, 0x401100);
        root.pop();
        root.push(0xb8);
        root.extend_from_slice(&0x500010u32.to_le_bytes());
        root.push(0xc3);
        let i = bytes_fixture(&[(0, root), (0x100, vec![0xc3]), (0x1ff, vec![0xc3, 0xe9, 0, 0, 0, 0]), (0x2ff, vec![0xc3, 0xc3])], &[(0x10, 0x401200), (0x14, 0x401300)], &[0x401000], &[0x401000]);
        let o = walk(&i);
        let rows = seeds(&i, &o, &BTreeMap::new());
        let by = |va: u32| rows.iter().find(|r| r.va == va).unwrap();
        assert!(by(0x401100).listed && by(0x401100).kind == "call");
        assert!(by(0x401300).listed && by(0x401300).kind == "table-code" && by(0x401300).preceded == "ret" && by(0x401300).ends == "ret");
        assert!(!by(0x401200).listed && by(0x401200).ends == "jmp" && by(0x401200).not_listed.starts_with("a code-address kind must end in a ret"));
        assert_eq!(by(0x401100).before, "0x00401000 +0x100 (size 16)");
    }

    #[test]
    fn a_jmp_slot_thunk_follows_the_images_word_and_the_words_a_capture_holds() {
        // 0x401000: jmp [0x500010]. The image's word is 0x401100 (code); a capture holds 0x401200.
        let thunk = vec![0xff, 0x25, 0x10, 0x00, 0x50, 0x00];
        let mut i = bytes_fixture(&[(0, thunk), (0x100, vec![0xc3]), (0x200, vec![0xc3])], &[(0x10, 0x401100)], &[0x401000, 0x401100], &[0x401000]);
        let mut runtime = vec![0u8; 0x200];
        runtime[0x10..0x14].copy_from_slice(&0x401200u32.to_le_bytes());
        let sc = std::rc::Rc::get_mut(i.scan.as_mut().unwrap()).unwrap();
        sc.runtime = vec![runtime];
        sc.image_base = 0x500000;
        let o = walk(&i);
        assert_eq!(reach(&o, 0x401100).via, "slot 0x00401000 [0x00500010] @0x00401000");
        assert_eq!(o.external[&0x401200].via, "slot-runtime 0x00401000 [0x00500010] @0x00401000");
        assert!(o.unread_slots.is_empty());
    }

    #[test]
    fn a_slot_that_holds_only_stubs_leaves_the_thunk_s_body_unread() {
        // The image's word is 0x401100: `push imm32; call rel32`, a first-call stub.
        let thunk = vec![0xff, 0x25, 0x10, 0x00, 0x50, 0x00];
        let stub = vec![0x68, 1, 2, 3, 4, 0xe8, 0, 0, 0, 0, 0xc3];
        let i = bytes_fixture(&[(0, thunk), (0x100, stub)], &[(0x10, 0x401100)], &[0x401000, 0x401100], &[0x401000]);
        let o = walk(&i);
        assert_eq!(o.unread_slots.get(&0x401000), Some(&(0x401000, 0x500010, 1)));
    }

    #[test]
    fn a_match_output_carries_the_rows_of_the_other_image() {
        let pairs = parse_pairs("a\tb\tevidence\n0x401000\t0x402000\tbytes\n0x401100\t0x402000\tbytes\n0x401200\t0x402200\tbytes\n", "p").unwrap();
        assert_eq!(pairs[&0x401100], 0x402000);
        let map: HashMap<u32, &str> = [(0x401000, "first"), (0x401100, "second"), (0x401200, "third"), (0x401300, "unpaired")].into();
        let (out, dropped) = carry(&map, &pairs);
        assert_eq!(out[&0x402000], "first", "the lowest key wins");
        assert_eq!(out[&0x402200], "third");
        assert_eq!(dropped, 1);
    }

    #[test]
    fn a_luareg_row_names_the_slot_it_expects() {
        let rows = parse_luareg_slots("table\tnamespace\tindex\tname\tfunction\n0x00b923a8\t\t2\tByte.Name\t0x00863860\n", "t").unwrap();
        assert_eq!(rows, vec![(0xb923a8 + 8 * 2 + 4, 0x863860, "Name".to_string())]);
    }

    #[test]
    fn an_address_inside_another_functions_decoded_code_is_no_start() {
        // 0x401100 is an export function whose code runs on to 0x401140; the root calls 0x401120 (a label of it) and
        // 0x401200 (a function of its own the export lacks).
        let mut root = vec![0xe8];
        root.extend_from_slice(&0x401120u32.wrapping_sub(0x401005).to_le_bytes());
        root.push(0xe8);
        root.extend_from_slice(&0x401200u32.wrapping_sub(0x40100a).to_le_bytes());
        root.push(0xc3);
        let mut a = vec![0x90u8; 0x40];
        a.push(0xc3);
        let i = bytes_fixture(&[(0, root), (0x100, a), (0x200, vec![0xc3])], &[], &[0x401000, 0x401100], &[0x401000]);
        let o = walk(&i);
        let rows = seeds(&i, &o, &BTreeMap::new());
        let by = |va: u32| rows.iter().find(|r| r.va == va).unwrap();
        assert!(by(0x401200).listed);
        assert!(!by(0x401120).listed);
        assert_eq!(by(0x401120).inside, Some(0x401100));
        assert_eq!(by(0x401120).not_listed, "inside an export function");
    }

    #[test]
    fn a_jmp_target_that_is_no_aligned_start_is_a_continuation_not_a_function() {
        // 0x401020 is mid-function code; 0x401100 is 16-aligned right after a ret.
        let i = bytes_fixture(&[(0x24, vec![0x90, 0x90, 0xc3]), (0xff, vec![0xc3, 0xc3])], &[], &[0x401000], &[0x401000]);
        let mut o = walk(&i);
        for a in [0x401024u32, 0x401100] {
            o.external.insert(a, Reach { root: "entry".into(), via: "jmp 0x02400000 @0x02400010".into() });
        }
        let rows = seeds(&i, &o, &BTreeMap::new());
        let by = |va: u32| rows.iter().find(|r| r.va == va).unwrap();
        assert!(by(0x401100).listed);
        assert!(!by(0x401024).listed);
        assert!(by(0x401024).not_listed.starts_with("a jmp target that is no start"));
    }

    #[test]
    fn a_dword_in_a_dead_object_is_residue_and_a_function_nothing_names_is_control() {
        let i = bytes_fixture(&[], &[(0x10, 0x401100)], &[0x401000, 0x401100, 0x401200], &[0x401000]);
        let o = walk(&i);
        let r = residue(&i, &o);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].va, 0x401100);
        assert_eq!(r[0].cause, "object-unnamed");
        assert_eq!(unreferenced_control(&i, &o), vec![0x401200]);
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
