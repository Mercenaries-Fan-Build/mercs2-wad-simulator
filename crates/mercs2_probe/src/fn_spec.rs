//! `fn-spec`: draft the `fn-vectors` spec of one exe function by running it.
//!
//! ```text
//! mercs2_probe fn-spec <va> --image <exe or image.bin> [--functions <functions.jsonl>] [--services <keys.yaml>] [--dump <memory dump>] [--out <spec.yaml>]
//! mercs2_probe fn-spec --list <file of addresses> --image <exe or image.bin> [--functions <functions.jsonl>] [--services <keys.yaml>] [--dump <memory dump>] --out-dir <dir>
//! ```
//!
//! `--services` is a YAML file of the service keys of [`crate::fn_services`] (`imports`, `win32`, `thread`,
//! `allocator`, `libraries`, `slots`, `dump`). The search for cases runs on a machine configured with them and every
//! drafted spec carries them, so a function that calls an import, reads `fs:` or jumps through a SecuROM slot is drafted
//! with the models, libraries or slots its rows ran through instead of refused. Discovery of a function's inputs goes
//! through such a call without running it ([`crate::fn_services::discovery_stubs`]: a `ret n` that answers 0, or a pointer to a
//! scratch block for `TlsGetValue`, `FlsGetValue` and the allocator entries), so inputs read after it are named; the draft says
//! which calls discovery went through in its `# UNSETTLED:` lines, and its rows are run on the machine with the real models.
//! `--dump` is the memory dump `libraries` and `slots` read.
//!
//! `--image` is a PE file (`MZ`) or a raw `image.bin` at 0x400000. `--functions` is the Ghidra export
//! (`output/_ghidra_exports/pc-v10.functions.jsonl`): it gives a function's size and its call sites; without it
//! the size comes from following the function's branches and a return value is kept when the function wrote it.
//! The decompile is never read.
//!
//! # What it does
//!
//! 1. **Discovery** ([`crate::fn_trace`]): runs the function with every register and stack word set to the
//!    address of its own marked region. A register read before any write is an input; an access inside a
//!    region is a dereference of that input at that offset; a dword read from a region is a pointer to a
//!    child region, whose accesses are named the same way; absolute addresses in writable image sections are
//!    globals; the `ret`'s popped bytes give the convention with the register inputs; `eax`, `edx`, `xmm0`
//!    and the x87 stack depth at the `ret` give the outputs.
//! 2. **Search**: the draft's inputs become slots (scalars, block fields, globals). Starting from all-zero
//!    inputs, each slot takes in turn the constants the function's own instructions compare against (with
//!    their neighbours) and the float edge values; a run that returns and executes an instruction no earlier
//!    case did becomes a case and a base for the next round, until nothing new is reached or the budget is
//!    spent. A block that a run reads past is grown and the run repeated.
//! 3. **Spec**: written with the cases found, then `generate:` seeded cases; the whole spec is run through
//!    `fn-vectors` itself, and `generate` is narrowed or dropped until every row returns. Coverage and the
//!    one-way branches come from that run.
//!
//! Anything not settled is a `# UNSETTLED:` comment at the top of the spec.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use iced_x86::{FlowControl, InstructionInfoFactory, Mnemonic, OpAccess, OpKind, Register};

use crate::fn_emu::{Machine, MappedImage, Setup, Stop, POOL_BASE, STACK_TOP};
use crate::fn_trace::{class_of, decode_at, image_bytes, Body, Cls, Input, Report, Tracer, FIRST_CHILD, GPR, GPR_NAMES, ROOTS, STACK_ROOT0, STACK_WORDS};
use crate::fn_vectors::{sha256_of, vectors_on, Counts};

const USAGE: &str = "usage: mercs2_probe fn-spec <va> --image <exe or image.bin> [--functions <functions.jsonl>] [--services <keys.yaml>] [--dump <memory dump>] [--out <spec.yaml>]\n       mercs2_probe fn-spec --list <file of addresses> --image <exe or image.bin> [--functions <functions.jsonl>] [--services <keys.yaml>] [--dump <memory dump>] --out-dir <dir>";
const RUN_BUDGET: usize = 12_000;
const FRONTIER: usize = 10;
const ARRAY_FIELDS: usize = 8192;
/// Child blocks drafted for one function; the pool the emulator lays blocks in is 1 MiB.
const MAX_CHILD_BLOCKS: usize = 24;
/// A run of this many neighbouring words is an array: its ends are fields, the middle is left at the block's fill.
const RUN_FIELDS: usize = 32;
/// Accesses to one region in one discovery run that count towards its fields and extent.
const ACCESSES_PER_RUN: usize = 256;
/// A block is drafted up to this size; an access further out is arithmetic on an input that was marked as a pointer.
const BLOCK_LIMIT: i64 = 0x10000;
const SEARCH_STEPS: u64 = 50_000;
const VECTORS_LIMIT: usize = 900_000;
const ROUNDS: usize = 6;

// ---------------------------------------------------------------------------------------------------------
// what is known about a function from outside the emulator

#[derive(Clone, Default)]
struct FnInfo {
    size: Option<u32>,
    callers: Vec<u32>,
}

fn parse_hex(s: &str) -> Option<u32> {
    u32::from_str_radix(s.trim().trim_start_matches("0x").trim_start_matches("0X"), 16).ok()
}

/// `va`, `size` and call sites of the wanted functions from the Ghidra export.
fn read_functions(path: &Path, wanted: &BTreeSet<u32>) -> Result<BTreeMap<u32, FnInfo>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let Some(p) = line.find("\"va\":\"") else { continue };
        if !line.starts_with("{\"kind\":\"function\"") {
            continue;
        }
        let Some(va) = line.get(p + 6..p + 16).and_then(parse_hex) else { continue };
        if !wanted.contains(&va) {
            continue;
        }
        let v: serde_json::Value = serde_json::from_str(line).map_err(|e| format!("{}: function 0x{va:08x}: {e}", path.display()))?;
        let size = v.get("size").and_then(|s| s.as_u64()).map(|s| s as u32);
        let callers = v
            .get("callers")
            .and_then(|c| c.as_array())
            .map(|a| a.iter().filter_map(|c| c.get("site").and_then(|s| s.as_str()).and_then(parse_hex)).collect())
            .unwrap_or_default();
        out.insert(va, FnInfo { size, callers });
    }
    Ok(out)
}

/// Whether the code after each call site reads the register, `None` when no call site is known.
struct Consumed {
    eax: Option<bool>,
    edx: Option<bool>,
    xmm0: Option<bool>,
    st0: Option<bool>,
}

fn consumers(image: &MappedImage, callers: &[u32]) -> Consumed {
    if callers.is_empty() {
        return Consumed { eax: None, edx: None, xmm0: None, st0: None };
    }
    let (mut eax, mut edx, mut xmm0, mut st0) = (false, false, false, false);
    let mut factory = InstructionInfoFactory::new();
    for &site in callers {
        let Some(call) = decode_at(image, site) else { continue };
        if !matches!(call.flow_control(), FlowControl::Call | FlowControl::IndirectCall) {
            continue;
        }
        let mut at = site + call.len() as u32;
        let (mut d_eax, mut d_edx, mut d_x0) = (false, false, false);
        for _ in 0..16 {
            let Some(i) = decode_at(image, at) else { break };
            if !matches!(i.flow_control(), FlowControl::Next) {
                break;
            }
            let used: Vec<(Register, OpAccess)> = factory.info(&i).used_registers().iter().map(|u| (u.register(), u.access())).collect();
            let zero = matches!(i.mnemonic(), Mnemonic::Xor | Mnemonic::Sub | Mnemonic::Pxor | Mnemonic::Xorps) && i.op_count() == 2 && i.op0_kind() == OpKind::Register && i.op1_kind() == OpKind::Register && i.op0_register() == i.op1_register();
            let name = format!("{:?}", i.mnemonic());
            if name.starts_with('F') && !d_x0 && matches!(name.as_str(), "Fstp" | "Fst" | "Fistp" | "Fadd" | "Fmul" | "Fsub" | "Fdiv" | "Fcomp" | "Fcom" | "Faddp" | "Fmulp" | "Fsubp" | "Fdivp" | "Fchs" | "Fabs" | "Fsqrt" | "Fxch" | "Fucomip" | "Fcomip" | "Fisttp" | "Fsubr" | "Fdivr" | "Fsubrp" | "Fdivrp") {
                st0 = true;
            }
            for (r, a) in &used {
                let reads = matches!(a, OpAccess::Read | OpAccess::ReadWrite | OpAccess::CondRead | OpAccess::ReadCondWrite);
                if !reads || (zero && *r == i.op0_register()) {
                    continue;
                }
                match r.full_register32() {
                    Register::EAX if !d_eax => eax = true,
                    Register::EDX if !d_edx => edx = true,
                    _ if *r == Register::XMM0 && !d_x0 => xmm0 = true,
                    _ => {}
                }
            }
            for (r, a) in &used {
                if matches!(a, OpAccess::Write) {
                    match r.full_register32() {
                        Register::EAX => d_eax = true,
                        Register::EDX => d_edx = true,
                        _ if *r == Register::XMM0 => d_x0 = true,
                        _ => {}
                    }
                }
            }
            at += i.len() as u32;
        }
    }
    Consumed { eax: Some(eax), edx: Some(edx), xmm0: Some(xmm0), st0: Some(st0) }
}

/// Constants the function's own instructions compare against.
#[derive(Default)]
struct Consts {
    ints: BTreeSet<u32>,
    f32s: BTreeSet<u32>,
    f64s: BTreeSet<u64>,
}

fn consts(body: &Body, image: &MappedImage) -> Consts {
    use Mnemonic::*;
    let mut c = Consts::default();
    for i in body.insns.values() {
        if matches!(i.mnemonic(), Cmp | Test | Sub | Add | And | Or | Xor | Sbb | Adc | Imul | Mov) {
            for k in 0..i.op_count() {
                if matches!(i.op_kind(k), OpKind::Immediate8 | OpKind::Immediate16 | OpKind::Immediate32 | OpKind::Immediate8to16 | OpKind::Immediate8to32 | OpKind::Immediate32to64) {
                    c.ints.insert(i.immediate(k) as u32);
                }
            }
        }
        let has_mem = (0..i.op_count()).any(|k| i.op_kind(k) == OpKind::Memory);
        if has_mem && i.memory_base() == Register::None && i.memory_index() == Register::None {
            let at = i.memory_displacement64() as u32;
            match (class_of(i), i.memory_size().size()) {
                (Cls::F32, 4) => {
                    if let Some(b) = image_bytes(image, at, 4).filter(|b| b.len() == 4) {
                        c.f32s.insert(u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
                    }
                }
                (Cls::F64, 8) => {
                    if let Some(b) = image_bytes(image, at, 8).filter(|b| b.len() == 8) {
                        c.f64s.insert(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]));
                    }
                }
                _ => {}
            }
        }
    }
    c
}

// ---------------------------------------------------------------------------------------------------------
// discovery: what the function reads, dereferences and writes

#[derive(Default)]
struct Shape {
    reg_in: [bool; 7],
    xmm_in: [Option<Cls>; 8],
    stack: BTreeSet<(u32, u8, Cls)>,
    reads: BTreeSet<(u32, i64, u8, Cls)>,
    writes: BTreeSet<(u32, i64, u8)>,
    extent: BTreeMap<u32, i64>,
    lowest: BTreeMap<u32, i64>,
    greads: BTreeSet<(u32, u8, Cls)>,
    gwrites: BTreeSet<(u32, u8)>,
    ptr_roots: BTreeSet<u32>,
    tree: BTreeMap<(u32, u32), u32>,
    pops: BTreeSet<u32>,
    eax_def: bool,
    edx_def: bool,
    xmm0_def: Option<Cls>,
    x87_in: i32,
    x87_end: i32,
    fs: BTreeSet<u32>,
    unmodeled: BTreeSet<String>,
    stops: Vec<Stop>,
    exhausted: bool,
    returned: usize,
}

impl Shape {
    fn absorb(&mut self, r: &Report) {
        self.stops.push(r.stop.clone());
        for i in 0..7 {
            self.reg_in[i] |= r.reg_in[i].is_some();
        }
        for i in 0..8 {
            if let (None, Some((_, c))) = (self.xmm_in[i], r.xmm_in[i]) {
                self.xmm_in[i] = Some(c);
            }
        }
        for s in &r.stack {
            self.stack.insert((s.off, s.size, s.cls));
        }
        let mut written: BTreeSet<(u32, i64)> = BTreeSet::new();
        // a loop over a count that is a marked address walks thousands of words: only the first accesses of a region in a run count
        let mut seen: BTreeMap<u32, usize> = BTreeMap::new();
        for a in &r.racc {
            let n = seen.entry(a.rk).or_insert(0);
            *n += 1;
            if *n > ACCESSES_PER_RUN {
                continue;
            }
            if (a.rk >= STACK_ROOT0 + STACK_WORDS as u32 && a.rk < ROOTS) || a.off >= BLOCK_LIMIT || a.off < -0x1000 {
                self.unmodeled.insert("an input used as a pointer and in arithmetic: an access more than 64 KiB from its marked address".to_string());
                continue;
            }
            let e = self.extent.entry(a.rk).or_insert(0);
            *e = (*e).max(a.off + a.size as i64);
            if a.off < 0 {
                let l = self.lowest.entry(a.rk).or_insert(0);
                *l = (*l).min(a.off);
            }
            if a.rk < ROOTS {
                self.ptr_roots.insert(a.rk);
            }
            let bytes: Vec<(u32, i64)> = (0..a.size as i64).map(|b| (a.rk, a.off + b)).collect();
            if a.write {
                self.writes.insert((a.rk, a.off, a.size));
                written.extend(bytes);
            } else if bytes.iter().any(|b| !written.contains(b)) {
                self.reads.insert((a.rk, a.off, a.size, a.cls));
            }
        }
        let mut gw: BTreeSet<u32> = BTreeSet::new();
        for g in &r.gacc {
            if g.write {
                self.gwrites.insert((g.addr, g.size));
                gw.extend((0..g.size as u32).map(|b| g.addr + b));
            } else if (0..g.size as u32).any(|b| !gw.contains(&(g.addr + b))) {
                self.greads.insert((g.addr, g.size, g.cls));
            }
        }
        self.fs.extend(r.fs.iter().copied());
        self.unmodeled.extend(r.unmodeled.iter().cloned());
        self.x87_in = self.x87_in.max(r.x87_in);
        self.exhausted |= r.exhausted;
        if r.stop == Stop::Returned {
            self.returned += 1;
            let popped = r.esp.wrapping_sub(STACK_TOP + 4);
            if popped <= 64 {
                self.pops.insert(popped);
            } else {
                self.unmodeled.insert(format!("ret leaves esp {} bytes from the return address", popped as i32));
            }
            self.eax_def |= r.defined[0];
            self.edx_def |= r.defined[2];
            if r.xdef[0] {
                self.xmm0_def = r.xcls[0];
            }
            self.x87_end = self.x87_end.max(r.x87_end);
        }
    }

    fn signature(&self) -> (usize, usize, usize, usize, usize, usize, usize, bool, bool) {
        let regs = self.reg_in.iter().filter(|b| **b).count() + self.xmm_in.iter().filter(|x| x.is_some()).count();
        (self.reads.len(), self.writes.len(), self.ptr_roots.len(), self.stack.len(), self.greads.len() + self.gwrites.len(), self.tree.len(), regs, self.eax_def || self.edx_def, self.xmm0_def.is_some() || self.x87_end > 0)
    }
}

fn discovery_input(ptr_roots: &BTreeSet<u32>, variant: usize, pattern: bool) -> Input {
    let small = [0u32, 1, 0xFFFF_FFFF];
    let val = |rk: u32| if variant == 0 || ptr_roots.contains(&rk) { crate::fn_trace::region_ptr(rk) } else { small[variant - 1] };
    let mut regs = [0u32; 7];
    for (i, r) in regs.iter_mut().enumerate() {
        *r = val(i as u32);
    }
    let mut stack = [0u32; STACK_WORDS];
    for (k, w) in stack.iter_mut().enumerate() {
        *w = val(STACK_ROOT0 + k as u32);
    }
    let mut xmm = [[0u8; 16]; 8];
    for x in xmm.iter_mut() {
        x[..4].copy_from_slice(&1.0f32.to_le_bytes());
    }
    Input { regs, stack, xmm, pattern, max_steps: 20_000, control_word: 0x027F, fields: Vec::new(), pokes: Vec::new() }
}

fn discover(tracer: &mut Tracer, body: &Body) -> Result<Shape, String> {
    let range = (body.va, body.end());
    tracer.reset_tree();
    let mut shape = Shape::default();
    for _round in 0..4 {
        let before = shape.signature();
        for pattern in [true, false] {
            for variant in 0..4 {
                let input = discovery_input(&shape.ptr_roots, variant, pattern);
                let rep = tracer.run(body.va, range, &input)?;
                shape.absorb(&rep);
            }
        }
        shape.tree = tracer.tree();
        if shape.signature() == before {
            break;
        }
    }
    Ok(shape)
}

// ---------------------------------------------------------------------------------------------------------
// the draft: arguments, blocks, globals

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Loc {
    Reg(usize),
    Stack(usize),
    Xmm(usize),
    St0,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SK {
    Int,
    F32,
    F64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BK {
    This,
    In,
    Out,
    InOut,
    Heap,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FK {
    U8,
    U16,
    Int,
    F32,
    F64,
    Ptr(usize),
}

#[derive(Clone, Debug)]
struct Field {
    name: String,
    off: u32,
    kind: FK,
}

#[derive(Clone, Debug)]
struct Scalar {
    name: String,
    kind: SK,
    loc: Loc,
    /// A stack word the function never reads, kept so the others sit where it reads them.
    pad: bool,
}

#[derive(Clone, Debug)]
struct Block {
    name: String,
    rk: u32,
    kind: BK,
    size: u32,
    /// A search run that reads past the block grows it up to here; a read further out is the case's fault (an index or count from an input).
    cap: u32,
    fields: Vec<Field>,
    /// An array: the spec gives the block no fields and its bytes are generated whole.
    raw: bool,
    loc: Option<Loc>,
    written: bool,
}

#[derive(Clone, Debug)]
struct Glob {
    name: String,
    addr: u32,
    size: u32,
    read: bool,
    written: bool,
    cls: Cls,
}

#[derive(Clone, Copy, Debug)]
enum Item {
    S(usize),
    B(usize),
    G(usize),
}

struct Draft {
    va: u32,
    convention: &'static str,
    pops: u32,
    pops_explicit: bool,
    scalars: Vec<Scalar>,
    blocks: Vec<Block>,
    globals: Vec<Glob>,
    /// Image words the function reads and that point into the image: set before every case, not inputs.
    pokes: Vec<(u32, Vec<u8>)>,
    order: Vec<Item>,
    eax: bool,
    edx: bool,
    st0: bool,
    xmm0: Option<Cls>,
    unsettled: BTreeSet<String>,
}

fn round16(n: i64) -> u32 {
    (((n.max(1) as u64) + 15) & !15) as u32
}

fn child_name(parent: &str, off: u32) -> String {
    format!("{parent}_{off:x}")
}

fn field_kinds(off: u32, size: u8, cls: Cls) -> Vec<(u32, FK)> {
    match (size, cls) {
        (1, _) => vec![(off, FK::U8)],
        (2, _) => vec![(off, FK::U16)],
        (4, Cls::F32) => vec![(off, FK::F32)],
        (4, _) => vec![(off, FK::Int)],
        (8, Cls::F64) => vec![(off, FK::F64)],
        (8, _) => vec![(off, FK::Int), (off + 4, FK::Int)],
        (16, Cls::P64) => vec![(off, FK::F64), (off + 8, FK::F64)],
        (16, Cls::P32) => (0..4).map(|k| (off + 4 * k, FK::F32)).collect(),
        (16, _) => (0..4).map(|k| (off + 4 * k, FK::Int)).collect(),
        (n, _) => (0..n as u32 / 4).map(|k| (off + 4 * k, FK::Int)).collect(),
    }
}

fn fk_width(k: FK) -> u32 {
    match k {
        FK::U8 => 1,
        FK::U16 => 2,
        FK::Int | FK::F32 | FK::Ptr(_) => 4,
        FK::F64 => 8,
    }
}

/// The typed, non-overlapping fields a region's input reads give.
fn region_fields(shape: &Shape, rk: u32, name: &str, child_block: &BTreeMap<u32, usize>, unsettled: &mut BTreeSet<String>) -> Vec<Field> {
    let mut pieces: BTreeMap<u32, FK> = BTreeMap::new();
    for (r, off, size, cls) in &shape.reads {
        if *r != rk {
            continue;
        }
        if *off < 0 {
            continue;
        }
        for (o, k) in field_kinds(*off as u32, *size, *cls) {
            let e = pieces.entry(o).or_insert(k);
            let float = |k: FK| matches!(k, FK::F32 | FK::F64);
            if fk_width(k) > fk_width(*e) || (fk_width(k) == fk_width(*e) && float(k) && !float(*e)) {
                *e = k;
            }
        }
    }
    for ((p, off), c) in &shape.tree {
        if *p == rk {
            if let Some(bi) = child_block.get(c) {
                pieces.insert(*off, FK::Ptr(*bi));
            }
        }
    }
    let mut fields: Vec<Field> = Vec::new();
    let mut end = 0u32;
    for (o, k) in pieces {
        if o < end {
            continue;
        }
        end = o + fk_width(k);
        fields.push(Field { name: format!("f{o:x}"), off: o, kind: k });
    }
    // runs of neighbouring words: keep four at each end
    let mut out: Vec<Field> = Vec::new();
    let mut i = 0;
    while i < fields.len() {
        let mut j = i + 1;
        while j < fields.len() && fields[j].off == fields[j - 1].off + fk_width(fields[j - 1].kind) && !matches!(fields[j].kind, FK::Ptr(_)) && !matches!(fields[j - 1].kind, FK::Ptr(_)) {
            j += 1;
        }
        if j - i > RUN_FIELDS {
            unsettled.insert(format!("{name}: {} neighbouring words from offset 0x{:x} are read as an array; the first and last four are fields, the rest stay at the fill", j - i, fields[i].off));
            out.extend(fields[i..i + 4].iter().cloned());
            out.extend(fields[j - 4..j].iter().cloned());
        } else {
            out.extend(fields[i..j].iter().cloned());
        }
        i = j;
    }
    out
}

fn build_draft(shape: &Shape, body: &Body, info: &FnInfo, image: &MappedImage) -> Draft {
    let mut unsettled: BTreeSet<String> = BTreeSet::new();
    // blocks: roots that were dereferenced, children reached through them
    let touched: BTreeSet<u32> = shape.extent.keys().copied().collect();
    let root_name = |rk: u32| -> String {
        if (rk as usize) < 7 {
            GPR_NAMES[rk as usize].to_string()
        } else {
            format!("s{}", rk - STACK_ROOT0)
        }
    };
    let mut names: BTreeMap<u32, String> = BTreeMap::new();
    for rk in touched.iter().copied().filter(|r| *r < ROOTS) {
        names.insert(rk, root_name(rk));
    }
    // children in key order: a child's parent is always allocated before it
    let mut child_parent: BTreeMap<u32, (u32, u32)> = BTreeMap::new();
    for ((p, off), c) in &shape.tree {
        child_parent.insert(*c, (*p, *off));
    }
    // a block the function reads in many places is an array: drafted as raw bytes, and what it points to is not followed
    let array_like: BTreeSet<u32> = touched.iter().copied().filter(|rk| shape.reads.iter().filter(|r| r.0 == *rk).count() > ARRAY_FIELDS).collect();
    for c in touched.iter().copied().filter(|r| *r >= FIRST_CHILD) {
        if let Some((p, off)) = child_parent.get(&c) {
            if array_like.contains(p) {
                continue;
            }
            if let Some(pn) = names.get(p).cloned() {
                names.insert(c, child_name(&pn, *off));
            }
        }
    }
    let children: Vec<u32> = names.keys().copied().filter(|r| *r >= FIRST_CHILD).collect();
    if children.len() > MAX_CHILD_BLOCKS {
        unsettled.insert(format!("{} child blocks are reached; the first {MAX_CHILD_BLOCKS} are drafted", children.len()));
        for c in &children[MAX_CHILD_BLOCKS..] {
            names.remove(c);
        }
    }
    let rks: Vec<u32> = names.keys().copied().collect();
    let child_block: BTreeMap<u32, usize> = rks.iter().enumerate().filter(|(_, r)| **r >= FIRST_CHILD).map(|(i, r)| (*r, i)).collect();
    // block index = position in rks
    let mut blocks: Vec<Block> = Vec::new();
    for (bi, rk) in rks.iter().enumerate() {
        let name = names[rk].clone();
        let read = shape.reads.iter().any(|r| r.0 == *rk);
        let written = shape.writes.iter().any(|w| w.0 == *rk);
        let raw = array_like.contains(rk);
        let fields = if raw {
            unsettled.insert(format!("{name} is read at more than {ARRAY_FIELDS} places: drafted as raw bytes, the pointers in it are not followed"));
            Vec::new()
        } else {
            region_fields(shape, *rk, &name, &child_block, &mut unsettled)
        };
        let kind = if *rk >= FIRST_CHILD {
            BK::Heap
        } else if *rk == 1 {
            BK::This
        } else if read && written {
            BK::InOut
        } else if written && fields.is_empty() && !raw {
            BK::Out
        } else if written {
            BK::InOut
        } else {
            BK::In
        };
        let ext = (*shape.extent.get(rk).unwrap_or(&0)).max(fields.iter().map(|f| (f.off + fk_width(f.kind)) as i64).max().unwrap_or(0));
        let loc = if (*rk as usize) < 7 { Some(Loc::Reg(*rk as usize)) } else if *rk < ROOTS { Some(Loc::Stack((*rk - STACK_ROOT0) as usize)) } else { None };
        if let Some(l) = shape.lowest.get(rk) {
            unsettled.insert(format!("{name}: accessed at offset {l}, before the pointer"));
        }
        blocks.push(Block { name, rk: *rk, kind, size: round16(ext), cap: 2 * round16(ext) + 0x100, fields, raw, loc, written });
        let _ = bi;
    }
    // scalars
    let mut scalars: Vec<Scalar> = Vec::new();
    for (i, used) in shape.reg_in.iter().enumerate() {
        if *used && !shape.ptr_roots.contains(&(i as u32)) {
            scalars.push(Scalar { name: GPR_NAMES[i].to_string(), kind: SK::Int, loc: Loc::Reg(i), pad: false });
        }
    }
    for (n, c) in shape.xmm_in.iter().enumerate() {
        match c {
            Some(Cls::F32) => scalars.push(Scalar { name: format!("xmm{n}"), kind: SK::F32, loc: Loc::Xmm(n), pad: false }),
            Some(Cls::F64) => scalars.push(Scalar { name: format!("xmm{n}"), kind: SK::F64, loc: Loc::Xmm(n), pad: false }),
            Some(other) => {
                unsettled.insert(format!("xmm{n} is read as {other:?}; the spec has no vector arguments"));
            }
            None => {}
        }
    }
    if shape.x87_in > 0 {
        scalars.push(Scalar { name: "st0".to_string(), kind: SK::F64, loc: Loc::St0, pad: false });
        unsettled.insert("st0 enters holding a value; its width (f32 or f64) is not visible in the registers, f64 assumed".to_string());
        if shape.x87_in > 1 {
            unsettled.insert(format!("the function reads {} x87 stack values at entry; the spec has one", shape.x87_in));
        }
    }
    // stack words
    let pops = shape.pops.iter().next().copied().unwrap_or(0);
    if shape.pops.len() > 1 {
        unsettled.insert(format!("the bytes popped at ret differ between runs: {:?}", shape.pops));
    }
    let mut words: BTreeMap<usize, SK> = BTreeMap::new();
    let mut f64_at: BTreeSet<usize> = BTreeSet::new();
    for (off, size, cls) in &shape.stack {
        let w = (*off / 4) as usize;
        if *size == 8 && *cls == Cls::F64 {
            f64_at.insert(w);
            words.insert(w, SK::F64);
            words.insert(w + 1, SK::F64);
            continue;
        }
        let k = if *cls == Cls::F32 && *size == 4 { SK::F32 } else { SK::Int };
        let e = words.entry(w).or_insert(k);
        if k == SK::Int && *e == SK::F32 {
            *e = SK::Int;
        }
    }
    for rk in shape.ptr_roots.iter().filter(|r| **r >= STACK_ROOT0) {
        words.insert((*rk - STACK_ROOT0) as usize, SK::Int);
    }
    let top = words.keys().next_back().map(|w| w + 1).unwrap_or(0).max((pops / 4) as usize);
    let mut w = 0;
    while w < top.min(STACK_WORDS) {
        let rk = STACK_ROOT0 + w as u32;
        if shape.ptr_roots.contains(&rk) {
            w += 1;
            continue;
        }
        if f64_at.contains(&w) {
            scalars.push(Scalar { name: format!("s{w}"), kind: SK::F64, loc: Loc::Stack(w), pad: false });
            w += 2;
            continue;
        }
        match words.get(&w) {
            Some(k) if !(*k == SK::F64) => scalars.push(Scalar { name: format!("s{w}"), kind: *k, loc: Loc::Stack(w), pad: false }),
            _ => scalars.push(Scalar { name: format!("s{w}"), kind: SK::Int, loc: Loc::Stack(w), pad: true }),
        }
        w += 1;
    }
    if top > STACK_WORDS {
        unsettled.insert(format!("{top} stack words are read; the tracer marks {STACK_WORDS}"));
    }
    // globals: ranges of the accessed image bytes, merged where they touch
    let mut spans: BTreeMap<u32, (u32, bool, bool, Cls)> = BTreeMap::new();
    let mut all: Vec<(u32, u32, bool, Cls)> = shape.greads.iter().map(|(a, s, c)| (*a, *s as u32, true, *c)).collect();
    all.extend(shape.gwrites.iter().map(|(a, s)| (*a, *s as u32, false, Cls::Int)));
    all.sort_by_key(|(a, s, r, _)| (*a, *s, *r));
    for (a, s, read, cls) in all {
        let hit = spans.iter().find(|(st, (len, r, w, _))| (a < **st + *len && a + s > **st) || ((a == **st + *len || a + s == **st) && *r == read && *w != read)).map(|(st, _)| *st);
        match hit {
            Some(st) => {
                let (len, r, w, c) = spans.remove(&st).expect("span");
                let lo = st.min(a);
                let hi = (st + len).max(a + s);
                spans.insert(lo, (hi - lo, r || read, w || !read, if read { cls } else { c }));
            }
            None => {
                spans.insert(a, (s, read, !read, cls));
            }
        }
    }
    let mut pokes: Vec<(u32, Vec<u8>)> = Vec::new();
    let globals: Vec<Glob> = spans
        .into_iter()
        .map(|(a, (s, r, w, c))| Glob { name: format!("g_{a:08x}"), addr: a, size: s, read: r, written: w, cls: c })
        .filter(|g| {
            // a word the function only reads and that holds an address inside the image is a code or data pointer: it stays as the image has it
            if !g.written && g.size == 4 {
                if let Some(b) = image_bytes(image, g.addr, 4).filter(|b| b.len() == 4) {
                    let v = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                    if v >= image.begin() && v < image.end() {
                        pokes.push((g.addr, b));
                        return false;
                    }
                }
            }
            true
        })
        .collect();
    // convention
    let ecx = shape.reg_in[1];
    let edx = shape.reg_in[2];
    let stack_bytes: u32 = scalars.iter().filter(|s| matches!(s.loc, Loc::Stack(_))).map(|s| if s.kind == SK::F64 { 8 } else { 4 }).sum::<u32>() + blocks.iter().filter(|b| matches!(b.loc, Some(Loc::Stack(_)))).count() as u32 * 4;
    let convention = match (ecx, edx) {
        (true, true) => "fastcall",
        (true, false) => "thiscall",
        _ if pops > 0 => "stdcall",
        _ => "cdecl",
    };
    let default_pops = if convention == "cdecl" { 0 } else { stack_bytes };
    let pops_explicit = pops != default_pops;
    // spec argument order: ecx, edx, other registers, xmm/st0, stack words, heap blocks, globals
    let mut order: Vec<Item> = Vec::new();
    let find_s = |loc: Loc| scalars.iter().position(|s| s.loc == loc);
    let find_b = |loc: Loc| blocks.iter().position(|b| b.loc == Some(loc));
    let push_loc = |order: &mut Vec<Item>, loc: Loc| {
        if let Some(i) = find_s(loc) {
            order.push(Item::S(i));
        } else if let Some(i) = find_b(loc) {
            order.push(Item::B(i));
        }
    };
    if ecx {
        push_loc(&mut order, Loc::Reg(1));
    }
    if edx && ecx {
        push_loc(&mut order, Loc::Reg(2));
    }
    for r in 0..7 {
        if !(r == 1 && ecx) && !(r == 2 && edx && ecx) {
            push_loc(&mut order, Loc::Reg(r));
        }
    }
    for n in 0..8 {
        push_loc(&mut order, Loc::Xmm(n));
    }
    push_loc(&mut order, Loc::St0);
    for w in 0..STACK_WORDS {
        push_loc(&mut order, Loc::Stack(w));
    }
    for (i, b) in blocks.iter().enumerate() {
        if b.loc.is_none() {
            order.push(Item::B(i));
        }
    }
    for (i, g) in globals.iter().enumerate() {
        if g.read {
            order.push(Item::G(i));
        }
    }
    // a thiscall/fastcall register argument must come first among the non-register arguments
    // (the order above does that); a register passed explicitly is named by `reg:` in the spec
    // outputs
    let consumed = consumers(image, &info.callers);
    let eax = shape.eax_def && consumed.eax != Some(false);
    let edx_out = shape.edx_def && consumed.edx != Some(false);
    let st0 = shape.x87_end >= 1 && consumed.st0 != Some(false);
    let xmm0 = shape.xmm0_def.filter(|_| consumed.xmm0 != Some(false));
    if !shape.fs.is_empty() {
        let at: Vec<String> = shape.fs.iter().take(4).map(|a| format!("0x{a:08x}")).collect();
        unsettled.insert(format!("reads fs: at {}", at.join(", ")));
    }
    for n in &shape.unmodeled {
        unsettled.insert(format!("not modelled by the tracer: {n}"));
    }
    if shape.exhausted {
        unsettled.insert("the child-region table filled up: some pointers loaded from blocks were not followed".to_string());
    }
    for s in &shape.stops {
        if let Stop::Left { target, import, from } = s {
            unsettled.insert(format!("a call left the image to 0x{target:08x} ({}) from 0x{from:08x}", import.as_deref().unwrap_or("not in the import table")));
        }
    }
    let _ = body;
    Draft { va: body.va, convention, pops, pops_explicit, scalars, blocks, globals, pokes, order, eax, edx: edx_out, st0, xmm0, unsettled }
}

// ---------------------------------------------------------------------------------------------------------
// slots, cases and the search

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotRef {
    Scalar(usize),
    Field(usize, usize),
    Global(usize),
    /// A raw block taken whole.
    Block(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotKind {
    Int(usize),
    F32,
    F64,
    Raw(usize),
}

#[derive(Clone, Copy, Debug)]
struct Slot {
    what: SlotRef,
    kind: SlotKind,
}

fn slots_of(d: &Draft) -> Vec<Slot> {
    let mut out = Vec::new();
    for item in &d.order {
        match *item {
            Item::S(i) => {
                if !d.scalars[i].pad {
                    out.push(Slot { what: SlotRef::Scalar(i), kind: match d.scalars[i].kind { SK::Int => SlotKind::Int(4), SK::F32 => SlotKind::F32, SK::F64 => SlotKind::F64 } });
                }
            }
            Item::B(b) => {
                if d.blocks[b].raw && d.blocks[b].kind != BK::Out {
                    out.push(Slot { what: SlotRef::Block(b), kind: SlotKind::Raw(d.blocks[b].size as usize) });
                }
                for (fi, f) in d.blocks[b].fields.iter().enumerate() {
                    let kind = match f.kind {
                        FK::U8 => SlotKind::Int(1),
                        FK::U16 => SlotKind::Int(2),
                        FK::Int => SlotKind::Int(4),
                        FK::F32 => SlotKind::F32,
                        FK::F64 => SlotKind::F64,
                        FK::Ptr(_) => continue,
                    };
                    if d.blocks[b].kind != BK::Out {
                        out.push(Slot { what: SlotRef::Field(b, fi), kind });
                    }
                }
            }
            Item::G(g) => {
                let size = d.globals[g].size as usize;
                let kind = match (size, d.globals[g].cls) {
                    (4, Cls::F32) => SlotKind::F32,
                    (8, Cls::F64) => SlotKind::F64,
                    (1, _) => SlotKind::Int(1),
                    (2, _) => SlotKind::Int(2),
                    (4, _) => SlotKind::Int(4),
                    _ => SlotKind::Raw(size),
                };
                out.push(Slot { what: SlotRef::Global(g), kind });
            }
        }
    }
    out
}

fn slot_len(k: SlotKind) -> usize {
    match k {
        SlotKind::Int(n) => n,
        SlotKind::F32 => 4,
        SlotKind::F64 => 8,
        SlotKind::Raw(n) => n,
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct Case {
    vals: Vec<Vec<u8>>,
    nulls: BTreeSet<usize>,
}

/// What each slot holds when a case does not set it: zero, except a global, which holds what the image holds.
fn slot_defaults(d: &Draft, slots: &[Slot], image: &MappedImage) -> Vec<Vec<u8>> {
    slots
        .iter()
        .map(|s| match s.what {
            SlotRef::Global(g) => {
                let want = d.globals[g].size as usize;
                let mut b = image_bytes(image, d.globals[g].addr, want).unwrap_or_default();
                b.resize(want, 0);
                b
            }
            _ => vec![0u8; slot_len(s.kind)],
        })
        .collect()
}

fn default_case(defaults: &[Vec<u8>]) -> Case {
    Case { vals: defaults.to_vec(), nulls: BTreeSet::new() }
}

fn int_bytes(v: u64, n: usize) -> Vec<u8> {
    v.to_le_bytes()[..n].to_vec()
}

fn candidates(kind: SlotKind, c: &Consts) -> Vec<Vec<u8>> {
    let mut set: BTreeSet<Vec<u8>> = BTreeSet::new();
    match kind {
        SlotKind::Int(n) => {
            let mask: u64 = if n >= 8 { u64::MAX } else { (1u64 << (8 * n)) - 1 };
            let mut vals: BTreeSet<u64> = BTreeSet::new();
            for v in [0u64, 1, 2, 3, 4, 8, 16, 0x7F, 0x80, 0xFF, 0x100, 0x7FFF, 0x8000, 0xFFFF, 0x7FFF_FFFF, 0x8000_0000, 0xFFFF_FFFF] {
                vals.insert(v & mask);
            }
            for &v in &c.ints {
                for d in [0u32, 1, u32::MAX] {
                    vals.insert(v.wrapping_add(d) as u64 & mask);
                }
            }
            for v in vals {
                set.insert(int_bytes(v, n));
            }
        }
        SlotKind::F32 => {
            let mut bits: BTreeSet<u32> = [0, 0x8000_0000, 0x3F80_0000, 0xBF80_0000, 1, 0x007F_FFFF, 0x0080_0000, 0x7F7F_FFFF, 0xFF7F_FFFF, 0x7F80_0000, 0xFF80_0000, 0x7FC0_0000, 0x7FA0_0000, 0x4000_0000, 0x3F00_0000].into_iter().collect();
            for &b in &c.f32s {
                let (sign, mag) = (b & 0x8000_0000, b & 0x7FFF_FFFF);
                bits.insert(b);
                bits.insert(sign | mag.saturating_add(1).min(0x7F80_0000));
                bits.insert(sign | mag.saturating_sub(1));
                bits.insert(b ^ 0x8000_0000);
            }
            for b in bits {
                set.insert(b.to_le_bytes().to_vec());
            }
        }
        SlotKind::F64 => {
            let mut bits: BTreeSet<u64> = [0, 0x8000_0000_0000_0000, 0x3FF0_0000_0000_0000, 0xBFF0_0000_0000_0000, 1, 0x000F_FFFF_FFFF_FFFF, 0x0010_0000_0000_0000, 0x7FEF_FFFF_FFFF_FFFF, 0x7FF0_0000_0000_0000, 0xFFF0_0000_0000_0000, 0x7FF8_0000_0000_0000].into_iter().collect();
            for &b in &c.f64s {
                let (sign, mag) = (b & (1 << 63), b & !(1 << 63));
                bits.insert(b);
                bits.insert(sign | mag.saturating_add(1));
                bits.insert(sign | mag.saturating_sub(1));
                bits.insert(b ^ (1 << 63));
            }
            for b in bits {
                set.insert(b.to_le_bytes().to_vec());
            }
        }
        SlotKind::Raw(n) => {
            set.insert(vec![0u8; n]);
            set.insert(vec![0xFF; n]);
        }
    }
    set.into_iter().collect()
}

/// Where each block's buffer sits, as `fn-vectors` places them.
fn block_addrs(d: &Draft, nulls: &BTreeSet<usize>) -> Vec<u32> {
    let mut addr = vec![0u32; d.blocks.len()];
    let mut next = POOL_BASE + 0x100;
    for item in &d.order {
        if let Item::B(b) = *item {
            if !nulls.contains(&b) {
                addr[b] = next;
                next = (next + d.blocks[b].size + 0x100 + 0xF) & !0xF;
            }
        }
    }
    addr
}

fn setup_for(d: &Draft, slots: &[Slot], case: &Case) -> (Setup, Vec<u32>) {
    let addr = block_addrs(d, &case.nulls);
    let mut regs: Vec<(crate::fn_emu::Reg, u32)> = Vec::new();
    let mut stack = [0u32; STACK_WORDS + 4];
    let mut xmm: Vec<(usize, [u8; 16])> = Vec::new();
    let mut st0: Option<Vec<u8>> = None;
    let mut buffers: Vec<(u32, Vec<u8>)> = Vec::new();
    let mut pokes: Vec<(u32, Vec<u8>)> = d.pokes.clone();
    let reg_of = |i: usize| crate::fn_emu::Reg::parse(GPR_NAMES[i]).expect("a register");
    let val_of = |what: SlotRef| slots.iter().position(|s| s.what == what);
    for (si, s) in d.scalars.iter().enumerate() {
        let bytes = match val_of(SlotRef::Scalar(si)) {
            Some(k) => case.vals[k].clone(),
            None => vec![0u8; if s.kind == SK::F64 { 8 } else { 4 }],
        };
        match s.loc {
            Loc::Reg(i) => regs.push((reg_of(i), u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))),
            Loc::Stack(w) => {
                for (k, c) in bytes.chunks(4).enumerate() {
                    stack[w + k] = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
                }
            }
            Loc::Xmm(n) => {
                let mut v = [0u8; 16];
                v[..bytes.len()].copy_from_slice(&bytes);
                xmm.push((n, v));
            }
            Loc::St0 => st0 = Some(bytes),
        }
    }
    for (bi, b) in d.blocks.iter().enumerate() {
        let ptr = addr[bi];
        match b.loc {
            Some(Loc::Reg(i)) => regs.push((reg_of(i), ptr)),
            Some(Loc::Stack(w)) => stack[w] = ptr,
            _ => {}
        }
        if case.nulls.contains(&bi) {
            continue;
        }
        let mut bytes = vec![if b.kind == BK::Out { 0xCD } else { 0 }; b.size as usize];
        if let Some(k) = val_of(SlotRef::Block(bi)) {
            let n = bytes.len().min(case.vals[k].len());
            bytes[..n].copy_from_slice(&case.vals[k][..n]);
        }
        for (fi, f) in b.fields.iter().enumerate() {
            match f.kind {
                FK::Ptr(c) => bytes[f.off as usize..f.off as usize + 4].copy_from_slice(&addr[c].to_le_bytes()),
                _ => {
                    if let Some(k) = val_of(SlotRef::Field(bi, fi)) {
                        let v = &case.vals[k];
                        bytes[f.off as usize..f.off as usize + v.len()].copy_from_slice(v);
                    }
                }
            }
        }
        buffers.push((ptr, bytes));
    }
    for (gi, g) in d.globals.iter().enumerate() {
        if g.read {
            let bytes = match val_of(SlotRef::Global(gi)) {
                Some(k) => case.vals[k].clone(),
                None => vec![0u8; g.size as usize],
            };
            pokes.push((g.addr, bytes));
        }
    }
    let mut frame = Vec::new();
    for w in stack {
        frame.extend_from_slice(&w.to_le_bytes());
    }
    let n = (d.scalars.iter().filter(|s| matches!(s.loc, Loc::Stack(_))).map(|s| if s.kind == SK::F64 { 8 } else { 4 }).sum::<usize>() + d.blocks.iter().filter(|b| matches!(b.loc, Some(Loc::Stack(_)))).count() * 4).max(d.pops as usize);
    frame.truncate(n);
    (
        Setup { entry: d.va, regs, stack: frame, buffers, control_word: 0x027F, max_steps: SEARCH_STEPS, watch: Vec::new(), pokes, st0, xmm, mxcsr: 0x1F80, thread_words: Vec::new() },
        addr,
    )
}

struct RunOut {
    stop: Stop,
    executed: BTreeSet<u32>,
}

/// Run one case, growing a block the function reads past and running again.
fn run_case(m: &mut Machine, d: &mut Draft, slots: &[Slot], case: &Case, body: &Body) -> Result<RunOut, String> {
    for _ in 0..10 {
        let (setup, addr) = setup_for(d, slots, case);
        let run = m.run(&setup)?;
        let tr = m.take_trace();
        if let Stop::Fault(t) = &run.stop {
            if let Some((at, size)) = parse_pool_fault(t) {
                let hit = d.blocks.iter().enumerate().find(|(i, b)| addr[*i] != 0 && at >= addr[*i] && at < addr[*i] + b.size + 0x100).map(|(i, _)| i);
                if let Some(b) = hit {
                    let need = round16((at + size - addr[b]) as i64);
                    if need > d.blocks[b].size && need <= d.blocks[b].cap {
                        d.blocks[b].size = need;
                        continue;
                    }
                }
            }
        }
        let executed = tr.executed.into_iter().filter(|a| body.insns.contains_key(a)).collect();
        return Ok(RunOut { stop: run.stop, executed });
    }
    Ok(RunOut { stop: Stop::Fault("a block kept growing: the function reads past it again after each growth (an index or a count from an input)".into()), executed: BTreeSet::new() })
}

/// `(address, width)` out of a fault message the emulator wrote for a pool access outside the buffers.
fn parse_pool_fault(t: &str) -> Option<(u32, u32)> {
    let rest = t.strip_prefix("read ").or_else(|| t.strip_prefix("write "))?;
    let (width, rest) = rest.split_once("B outside the argument buffers at 0x")?;
    let (addr, _) = rest.split_once(',')?;
    Some((u32::from_str_radix(addr, 16).ok()?, width.parse().ok()?))
}

struct Searched {
    cases: Vec<Case>,
    covered: BTreeSet<u32>,
    runs: usize,
    base_stop: Option<Stop>,
    notes: Vec<String>,
    /// Cases that faulted reading through a register the draft does not know as an input.
    probes: Vec<Case>,
}

/// A fault on an address the emulator gives an unset register: the function reads through an input the draft lacks.
fn through_unset_register(t: &str) -> bool {
    let Some(rest) = t.split("unmapped 0x").nth(1) else { return false };
    let Some(a) = rest.get(..8).and_then(|h| u32::from_str_radix(h, 16).ok()) else { return false };
    matches!(a >> 24, 0xA0 | 0xB0 | 0xC0 | 0xD0 | 0x51 | 0x52 | 0x53)
}

fn search(m: &mut Machine, d: &mut Draft, slots: &[Slot], defaults: &[Vec<u8>], c: &Consts, body: &Body) -> Result<Searched, String> {
    let mut out = Searched { cases: Vec::new(), covered: BTreeSet::new(), runs: 0, base_stop: None, notes: Vec::new(), probes: Vec::new() };
    let cands: Vec<Vec<Vec<u8>>> = slots.iter().map(|s| candidates(s.kind, c)).collect();
    // bases: every slot at its default, else every scalar at one
    let ones = {
        let mut z = default_case(defaults);
        for (i, s) in slots.iter().enumerate() {
            if matches!(s.what, SlotRef::Global(_)) {
                continue;
            }
            z.vals[i] = match s.kind {
                SlotKind::F32 => 1.0f32.to_le_bytes().to_vec(),
                SlotKind::F64 => 1.0f64.to_le_bytes().to_vec(),
                k => {
                    let mut v = vec![0u8; slot_len(k)];
                    v[0] = 1;
                    v
                }
            };
        }
        z
    };
    // FNV-1a of a case's values and nulls: the set of cases already run, without keeping each one
    let key = |c: &Case| -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for b in c.vals.iter().flatten().copied().chain(c.nulls.iter().flat_map(|n| (*n as u32).to_le_bytes())) {
            h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    };
    let mut seen_paths: BTreeSet<u64> = BTreeSet::new();
    let mut tried: BTreeSet<u64> = BTreeSet::new();
    let path_key = |e: &BTreeSet<u32>| -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for a in e {
            h = (h ^ *a as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    };
    let mut frontier: Vec<Case> = Vec::new();
    for base in [default_case(defaults), ones] {
        let r = run_case(m, d, slots, &base, body)?;
        out.runs += 1;
        tried.insert(key(&base));
        if r.stop == Stop::Returned {
            out.covered.extend(r.executed.iter().copied());
            seen_paths.insert(path_key(&r.executed));
            out.cases.push(base.clone());
            frontier.push(base);
            break;
        }
        if let Stop::Fault(t) = &r.stop {
            if through_unset_register(t) {
                out.probes.push(base.clone());
            }
        }
        out.base_stop.get_or_insert(r.stop);
    }
    if frontier.is_empty() {
        // neither base returns (a loop that needs a value, say): explore from the default one anyway
        frontier.push(default_case(defaults));
    }
    for _round in 0..ROUNDS {
        let mut next: Vec<Case> = Vec::new();
        let this: Vec<Case> = frontier.iter().take(FRONTIER).cloned().collect();
        for base in &this {
            // pointers: each block NULL
            // a variant is a block made NULL or one slot given one candidate; it is built when it runs
            let mut variants: Vec<(Option<usize>, usize, usize)> = Vec::new();
            for (bi, b) in d.blocks.iter().enumerate() {
                if b.kind != BK::Out && !base.nulls.contains(&bi) {
                    variants.push((Some(bi), 0, 0));
                }
            }
            for (si, cs) in cands.iter().enumerate() {
                for (ci, cand) in cs.iter().enumerate() {
                    if *cand != base.vals[si] {
                        variants.push((None, si, ci));
                    }
                }
            }
            for (null, si, ci) in variants {
                let mut v = base.clone();
                match null {
                    Some(bi) => {
                        v.nulls.insert(bi);
                    }
                    None => v.vals[si] = cands[si][ci].clone(),
                }
                if out.runs >= RUN_BUDGET {
                    out.notes.push(format!("the search stopped at its budget of {RUN_BUDGET} runs"));
                    return Ok(out);
                }
                if !tried.insert(key(&v)) {
                    continue;
                }
                let r = run_case(m, d, slots, &v, body)?;
                out.runs += 1;
                if r.stop != Stop::Returned {
                    if let Stop::Fault(t) = &r.stop {
                        if through_unset_register(t) && out.probes.len() < 40 {
                            out.probes.push(v);
                        }
                    }
                    continue;
                }
                let new_code = r.executed.iter().any(|a| !out.covered.contains(a));
                let new_path = seen_paths.insert(path_key(&r.executed));
                if new_code {
                    out.covered.extend(r.executed.iter().copied());
                    out.cases.push(v.clone());
                }
                if (new_code || new_path) && next.len() < FRONTIER {
                    next.push(v);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------------------
// the spec text

fn fmt_f32(b: &[u8]) -> String {
    let bits = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let x = f32::from_bits(bits);
    if x.is_normal() {
        format!("{x:?}")
    } else if bits == 0 {
        "0.0".into()
    } else {
        format!("\"0x{bits:08x}\"")
    }
}

fn fmt_f64(b: &[u8]) -> String {
    let bits = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
    let x = f64::from_bits(bits);
    if x.is_normal() {
        format!("{x:?}")
    } else if bits == 0 {
        "0.0".into()
    } else {
        format!("\"0x{bits:016x}\"")
    }
}

fn fmt_int(b: &[u8]) -> String {
    let mut v = 0u64;
    for (i, x) in b.iter().enumerate() {
        v |= (*x as u64) << (8 * i);
    }
    if b.len() == 4 && (v as u32 as i32) < 0 {
        format!("\"0x{v:08x}\"")
    } else {
        format!("{v}")
    }
}

fn fmt_slot(kind: SlotKind, b: &[u8]) -> String {
    match kind {
        SlotKind::Int(_) => fmt_int(b),
        SlotKind::F32 => fmt_f32(b),
        SlotKind::F64 => fmt_f64(b),
        SlotKind::Raw(_) => format!("\"{}\"", mercs2_formats::fn_vectors::encode_hex(b)),
    }
}

#[derive(Clone, Copy)]
struct Gen {
    count: usize,
    edges: bool,
    /// Integer fields and arguments are drawn from `lo..=hi` (the ladder's narrowing).
    int_range: Option<(i64, i64)>,
}

struct Header<'a> {
    unsettled: &'a BTreeSet<String>,
    info: &'a [String],
    /// The service keys (`imports:`, `libraries:`, `slots:`, …) written into the spec as given to `--services`.
    services: &'a str,
}

fn emit(d: &Draft, slots: &[Slot], cases: &[Case], gen: Option<Gen>, header: &Header, layout_raw: Option<&Path>) -> String {
    let mut s = String::new();
    for u in header.unsettled {
        s.push_str(&format!("# UNSETTLED: {u}\n"));
    }
    for i in header.info {
        s.push_str(&format!("# fn-spec: {i}\n"));
    }
    s.push_str(&format!("function: 0x{:08x}\nname: fn_{:08x}\nconvention: {}\nfpu_cw: 0x027F\n", d.va, d.va, d.convention));
    if d.pops_explicit {
        s.push_str(&format!("pops: {}\n", d.pops));
    }
    if !header.services.is_empty() {
        s.push_str(header.services);
        if !header.services.ends_with('\n') {
            s.push('\n');
        }
    }
    if let Some(p) = layout_raw {
        s.push_str(&format!("image: {{path: \"{}\", layout: raw}}\n", p.display()));
    }
    if !d.pokes.is_empty() {
        let p: Vec<String> = d.pokes.iter().map(|(a, b)| format!("{{address: 0x{a:08x}, bytes: \"{}\"}}", mercs2_formats::fn_vectors::encode_hex(b))).collect();
        s.push_str(&format!("poke: [{}]\n", p.join(", ")));
    }
    s.push_str("args:\n");
    let range = gen.and_then(|g| g.int_range);
    let rng = |tail: &str| match range {
        Some((lo, hi)) => format!(", min: {lo}, max: {hi}{tail}"),
        None => tail.to_string(),
    };
    let reg_of = |loc: Loc| match loc {
        Loc::Reg(i) => Some(GPR_NAMES[i].to_string()),
        Loc::Xmm(n) => Some(format!("xmm{n}")),
        Loc::St0 => Some("st0".to_string()),
        Loc::Stack(_) => None,
    };
    let explicit_reg = |loc: Loc| -> bool {
        match loc {
            Loc::Reg(1) => d.convention == "cdecl" || d.convention == "stdcall",
            Loc::Reg(2) => d.convention != "fastcall",
            Loc::Reg(_) | Loc::Xmm(_) | Loc::St0 => true,
            Loc::Stack(_) => false,
        }
    };
    for item in &d.order {
        match *item {
            Item::S(i) => {
                let sc = &d.scalars[i];
                let kind = match sc.kind {
                    SK::Int => "int",
                    SK::F32 => "f32",
                    SK::F64 => "f64",
                };
                let mut line = format!("  - {{name: {}, kind: {kind}", sc.name);
                if explicit_reg(sc.loc) {
                    if let Some(r) = reg_of(sc.loc) {
                        line.push_str(&format!(", reg: {r}"));
                    }
                }
                if sc.pad {
                    line.push_str(", min: 0, max: 0, default: 0");
                } else if sc.kind == SK::Int {
                    line.push_str(&rng(", default: 0"));
                } else {
                    line.push_str(", default: 0.0");
                }
                line.push_str("}\n");
                s.push_str(&line);
            }
            Item::B(b) => {
                let bl = &d.blocks[b];
                let kind = match bl.kind {
                    BK::This => "this",
                    BK::In => "in",
                    BK::Out => "out",
                    BK::InOut => "inout",
                    BK::Heap => "heap",
                };
                let mut line = format!("  - {{name: {}, kind: {kind}, size: 0x{:x}", bl.name, bl.size);
                if let Some(l) = bl.loc {
                    if explicit_reg(l) && bl.kind != BK::This {
                        if let Some(r) = reg_of(l) {
                            line.push_str(&format!(", reg: {r}"));
                        }
                    }
                }
                if bl.kind != BK::Out && !bl.fields.is_empty() {
                    let fields: Vec<String> = bl
                        .fields
                        .iter()
                        .map(|f| match f.kind {
                            FK::Ptr(c) => format!("{{name: {}, offset: {}, kind: ptr, to: {}}}", f.name, f.off, d.blocks[c].name),
                            FK::F32 => format!("{{name: {}, offset: {}, kind: f32, default: 0.0}}", f.name, f.off),
                            FK::F64 => format!("{{name: {}, offset: {}, kind: f64, default: 0.0}}", f.name, f.off),
                            FK::U8 => format!("{{name: {}, offset: {}, kind: u8, default: 0}}", f.name, f.off),
                            FK::U16 => format!("{{name: {}, offset: {}, kind: u16, default: 0}}", f.name, f.off),
                            FK::Int => format!("{{name: {}, offset: {}, kind: int{}, default: 0}}", f.name, f.off, match range { Some((lo, hi)) => format!(", min: {lo}, max: {hi}"), None => String::new() }),
                        })
                        .collect();
                    line.push_str(&format!(", fields: [{}]", fields.join(", ")));
                }
                line.push_str("}\n");
                s.push_str(&line);
            }
            Item::G(g) => {
                let gl = &d.globals[g];
                s.push_str(&format!("  - {{name: {}, kind: global, address: 0x{:08x}, size: {}}}\n", gl.name, gl.addr, gl.size));
            }
        }
    }
    // captures
    let mut cap: Vec<String> = Vec::new();
    if d.eax {
        cap.push("eax".into());
    }
    if d.edx {
        cap.push("edx".into());
    }
    if d.st0 {
        cap.push("st0".into());
    }
    match d.xmm0 {
        Some(Cls::F32) => cap.push("xmm0_lo32".into()),
        Some(Cls::F64) => cap.push("xmm0_lo64".into()),
        Some(_) => cap.push("xmm0".into()),
        None => {}
    }
    for b in &d.blocks {
        if b.written && b.kind != BK::In {
            cap.push(format!("\"out:{}\"", b.name));
        }
    }
    for g in d.globals.iter().filter(|g| g.written) {
        cap.push(format!("\"mem:0x{:08x}:{}\"", g.addr, g.size));
    }
    s.push_str(&format!("capture: [{}]\n", cap.join(", ")));
    // cases
    if !cases.is_empty() {
        s.push_str("cases:\n");
        for c in cases {
            let mut parts: Vec<String> = Vec::new();
            let mut blocks: BTreeMap<usize, Vec<String>> = BTreeMap::new();
            for (k, sl) in slots.iter().enumerate() {
                let zero = c.vals[k].iter().all(|b| *b == 0);
                if zero {
                    continue;
                }
                match sl.what {
                    SlotRef::Scalar(i) => parts.push(format!("{}: {}", d.scalars[i].name, fmt_slot(sl.kind, &c.vals[k]))),
                    SlotRef::Global(g) => parts.push(format!("{}: \"{}\"", d.globals[g].name, mercs2_formats::fn_vectors::encode_hex(&c.vals[k]))),
                    SlotRef::Block(b) => {
                        if !c.nulls.contains(&b) {
                            parts.push(format!("{}: \"{}\"", d.blocks[b].name, mercs2_formats::fn_vectors::encode_hex(&c.vals[k])));
                        }
                    }
                    SlotRef::Field(b, f) => blocks.entry(b).or_default().push(format!("{}: {}", d.blocks[b].fields[f].name, fmt_slot(sl.kind, &c.vals[k]))),
                }
            }
            for (b, fs) in blocks {
                if !c.nulls.contains(&b) {
                    parts.push(format!("{}: {{{}}}", d.blocks[b].name, fs.join(", ")));
                }
            }
            for b in &c.nulls {
                parts.push(format!("{}: null", d.blocks[*b].name));
            }
            s.push_str(&format!("  - {{{}}}\n", parts.join(", ")));
        }
    }
    if let Some(g) = gen {
        s.push_str(&format!("generate: {{seed: 1, count: {}, edges: {}}}\n", g.count, g.edges));
    }
    s
}

// ---------------------------------------------------------------------------------------------------------
// the driver

/// One row of `fn_spec.tsv`.
#[derive(Default, Clone)]
pub struct Row {
    pub va: u32,
    pub convention: String,
    pub pops: String,
    pub inputs: String,
    pub blocks: String,
    pub outputs: String,
    pub cases: String,
    pub coverage: String,
    pub unsettled: usize,
    pub ended: String,
    pub note: String,
}

impl Row {
    pub const HEADER: &'static str = "va\tconvention\tpops\tinputs\tblocks\toutputs\tcases\tcoverage\tunsettled\tended\tnote\n";

    fn line(&self) -> String {
        format!(
            "0x{:08x}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            self.va, self.convention, self.pops, self.inputs, self.blocks, self.outputs, self.cases, self.coverage, self.unsettled, self.ended, self.note
        )
    }
}

pub struct Env {
    image: MappedImage,
    image_sha: String,
    layout: &'static str,
    image_path: PathBuf,
    tracer: Tracer,
    machine: Machine,
    functions: BTreeMap<u32, FnInfo>,
    /// The service keys every draft carries (`--services`), as text, and parsed.
    services_text: String,
    service_keys: Option<crate::fn_services::ServiceKeys>,
    dump: Option<PathBuf>,
}

fn writable_ranges(file: &[u8], raw: bool, image: &MappedImage) -> Result<Vec<(u32, u32)>, String> {
    if raw {
        return Ok(vec![(image.begin(), image.end())]);
    }
    let (base, sections) = mercs2_formats::exe_image::parse_headers(file).map_err(|e| format!("{e}"))?;
    Ok(sections.iter().filter(|s| s.characteristics & 0x8000_0000 != 0 && s.characteristics & 0x2000_0000 == 0).map(|s| (base + s.virtual_address, base + s.virtual_address + s.virtual_size.max(s.raw_size))).collect())
}

impl Env {
    pub fn open(image_path: &Path, functions: Option<&Path>, wanted: &BTreeSet<u32>) -> Result<Env, String> {
        let bytes = std::fs::read(image_path).map_err(|e| format!("read {}: {e}", image_path.display()))?;
        let raw = bytes.get(..2) != Some(b"MZ");
        let image = if raw { MappedImage::raw(0x0040_0000, &bytes) } else { MappedImage::pe(&bytes)? };
        // an import slot holds the address of a library function, not a value the function takes as input
        let mut writable = writable_ranges(&bytes, raw, &image)?;
        for (slot, _) in &image.slots {
            let mut next = Vec::new();
            for (b, e) in writable {
                if *slot + 4 <= b || *slot >= e {
                    next.push((b, e));
                } else {
                    if b < *slot {
                        next.push((b, *slot));
                    }
                    if *slot + 4 < e {
                        next.push((*slot + 4, e));
                    }
                }
            }
            writable = next;
        }
        let tracer = Tracer::new(&image, writable)?;
        let mut machine = Machine::new(&image)?;
        machine.trace_on()?;
        let functions = match functions {
            Some(p) => read_functions(p, wanted)?,
            None => BTreeMap::new(),
        };
        let abs = std::fs::canonicalize(image_path).unwrap_or_else(|_| image_path.to_path_buf());
        Ok(Env { image, image_sha: sha256_of(&bytes), layout: if raw { "raw" } else { "pe" }, image_path: abs, tracer, machine, functions, services_text: String::new(), service_keys: None, dump: None })
    }

    /// Every draft runs under (and carries) the service keys in `services_file`, with `dump` for libraries and slots.
    pub fn with_services(mut self, services_file: Option<&Path>, dump: Option<PathBuf>) -> Result<Env, String> {
        if let Some(p) = services_file {
            let text = std::fs::read_to_string(p).map_err(|e| format!("read {}: {e}", p.display()))?;
            let keys: crate::fn_services::ServiceKeys = serde_norway::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))?;
            self.services_text = text;
            self.service_keys = Some(keys);
        }
        self.dump = dump;
        Ok(self)
    }

    /// Discovery runs the calls the services answer as `ret`s, so the inputs a function reads after such a call are named too.
    fn set_discovery_stubs(&mut self) -> Result<(), String> {
        let Some(keys) = &self.service_keys else { return Ok(()) };
        let stubs = crate::fn_services::discovery_stubs(keys, &self.machine.import_table())?;
        self.tracer.set_stubs(&stubs)
    }

    /// Put the services on the machine the search runs on.
    fn configure_services(&mut self) -> Result<(), String> {
        let Some(keys) = &self.service_keys else { return Ok(()) };
        let table = self.machine.import_table();
        let facts = crate::fn_services::ImageFacts { imports: &table, securom: self.machine.securom() };
        let ctx = draft_ctx(&self.dump);
        let services = crate::fn_services::build(keys, &facts, &ctx)?;
        self.machine.configure(services)
    }
}

fn draft_ctx(dump: &Option<PathBuf>) -> crate::fn_services::Ctx<'_> {
    crate::fn_services::Ctx { spec_dir: Path::new("."), dump: dump.as_deref() }
}

fn stop_name(s: &Stop) -> String {
    match s {
        Stop::Returned => "returned".into(),
        Stop::Fault(t) => format!("fault: {t}"),
        Stop::Left { target, import, from } => format!("left the image to 0x{target:08x} ({}) from 0x{from:08x}", import.as_deref().unwrap_or("not in the import table")),
        Stop::Limit => "ran out of instructions".into(),
    }
}

fn describe_inputs(d: &Draft) -> String {
    let mut v: Vec<String> = Vec::new();
    for item in &d.order {
        match *item {
            Item::S(i) => {
                let s = &d.scalars[i];
                if !s.pad {
                    v.push(format!("{}:{}", s.name, match s.kind { SK::Int => "int", SK::F32 => "f32", SK::F64 => "f64" }));
                }
            }
            Item::B(b) if d.blocks[b].loc.is_some() => v.push(format!("{}:ptr", d.blocks[b].name)),
            Item::G(g) => v.push(format!("{}:global", d.globals[g].name)),
            _ => {}
        }
    }
    if v.is_empty() { "-".into() } else { v.join(",") }
}

fn describe_outputs(d: &Draft) -> String {
    let mut v: Vec<String> = Vec::new();
    if d.eax {
        v.push("eax".into());
    }
    if d.edx {
        v.push("edx".into());
    }
    if d.st0 {
        v.push("st0".into());
    }
    if let Some(c) = d.xmm0 {
        v.push(format!("xmm0:{c:?}"));
    }
    for b in d.blocks.iter().filter(|b| b.written) {
        v.push(format!("out:{}", b.name));
    }
    for g in d.globals.iter().filter(|g| g.written) {
        v.push(format!("mem:{}", g.name));
    }
    if v.is_empty() { "-".into() } else { v.join(",") }
}

fn ended(c: &Counts) -> String {
    format!("returned={} badstack={} fault={} left={} limit={}", c.returned, c.badstack, c.fault, c.left, c.limit)
}

/// The unexecuted instructions that may read an input or reach past a block the executed ones saw.
fn unexecuted_findings(body: &Body, executed: &BTreeSet<u32>, d: &Draft) -> Vec<String> {
    let mut factory = InstructionInfoFactory::new();
    let mut first_write: BTreeMap<Register, u32> = BTreeMap::new();
    for (a, i) in &body.insns {
        for u in factory.info(i).used_registers() {
            if matches!(u.access(), OpAccess::Write | OpAccess::ReadWrite) {
                first_write.entry(u.register().full_register()).or_insert(*a);
            }
        }
        if i.mnemonic() == Mnemonic::Pop && i.op0_kind() == OpKind::Register {
            // a restore is not a definition
            first_write.remove(&i.op0_register().full_register());
        }
    }
    let known: BTreeSet<Register> = d.scalars.iter().filter_map(|s| if let Loc::Reg(i) = s.loc { Some(GPR[i].full_register()) } else { None }).chain(d.blocks.iter().filter_map(|b| if let Some(Loc::Reg(i)) = b.loc { Some(GPR[i].full_register()) } else { None })).collect();
    let max_extent = d.blocks.iter().map(|b| b.size as i64).max().unwrap_or(0);
    let mut out: Vec<String> = Vec::new();
    for (a, i) in &body.insns {
        if executed.contains(a) {
            continue;
        }
        let name = format!("{:?}", i.mnemonic());
        let zero = matches!(i.mnemonic(), Mnemonic::Xor | Mnemonic::Sub | Mnemonic::Pxor | Mnemonic::Xorps) && i.op_count() == 2 && i.op0_kind() == OpKind::Register && i.op1_kind() == OpKind::Register && i.op0_register() == i.op1_register();
        if i.mnemonic() == Mnemonic::Push && i.op0_kind() == OpKind::Register {
            continue;
        }
        for u in factory.info(i).used_registers() {
            let r = u.register();
            if !matches!(u.access(), OpAccess::Read | OpAccess::ReadWrite | OpAccess::CondRead) || zero {
                continue;
            }
            let full = r.full_register();
            let gpr = GPR.iter().any(|g| g.full_register() == full);
            if !(gpr || r.is_xmm()) || known.contains(&full) {
                continue;
            }
            let before = first_write.get(&full).is_none_or(|w| a < w);
            if before {
                out.push(format!("unexecuted code at 0x{a:08x} ({name}) reads {r:?} before any write: an input may not be seen"));
            }
        }
        if (0..i.op_count()).any(|k| i.op_kind(k) == OpKind::Memory) && i.memory_base() != Register::None && i.memory_base() != Register::ESP && i.memory_base() != Register::EBP {
            let disp = i.memory_displacement64() as i32 as i64;
            if disp >= 0 && disp + i.memory_size().size() as i64 > max_extent {
                out.push(format!("unexecuted code at 0x{a:08x} ({name}) addresses {:?}+0x{disp:x}, beyond every block's observed extent", i.memory_base()));
            }
        }
    }
    out
}

fn fail_row(va: u32, note: String) -> Row {
    Row { va, convention: "-".into(), pops: "-".into(), inputs: "-".into(), blocks: "-".into(), outputs: "-".into(), cases: "0".into(), coverage: "-".into(), unsettled: 0, ended: "-".into(), note: format!("no spec: {note}") }
}

/// A word the function only reads is a constant unless some case that reached new code changes it: the others stay as the image has them
/// (set by `poke:`), and what the function writes or reads back stays an input.
fn prune_globals(mut d: Draft, slots: Vec<Slot>, cases: Vec<Case>, image: &MappedImage) -> (Draft, Vec<Slot>, Vec<Case>) {
    let defaults = slot_defaults(&d, &slots, image);
    let mut keep = vec![true; d.globals.len()];
    for (gi, g) in d.globals.iter().enumerate() {
        if g.written {
            continue;
        }
        let used = slots.iter().position(|s| s.what == SlotRef::Global(gi)).is_some_and(|k| cases.iter().any(|c| c.vals[k] != defaults[k]));
        if !used {
            keep[gi] = false;
            let mut b = image_bytes(image, g.addr, g.size as usize).unwrap_or_default();
            b.resize(g.size as usize, 0);
            d.pokes.push((g.addr, b));
        }
    }
    let mut new_of = vec![usize::MAX; keep.len()];
    let mut kept: Vec<Glob> = Vec::new();
    let mut old_of: Vec<usize> = Vec::new();
    for (gi, g) in d.globals.iter().enumerate() {
        if keep[gi] {
            new_of[gi] = kept.len();
            old_of.push(gi);
            kept.push(g.clone());
        }
    }
    d.order = d
        .order
        .iter()
        .filter_map(|it| match *it {
            Item::G(g) if !keep[g] => None,
            Item::G(g) => Some(Item::G(new_of[g])),
            other => Some(other),
        })
        .collect();
    d.globals = kept;
    let new_slots = slots_of(&d);
    let remapped = cases
        .iter()
        .map(|c| Case {
            vals: new_slots
                .iter()
                .map(|ns| {
                    let what = match ns.what {
                        SlotRef::Global(ng) => SlotRef::Global(old_of[ng]),
                        w => w,
                    };
                    let k = slots.iter().position(|s| s.what == what).expect("a slot of the draft");
                    c.vals[k].clone()
                })
                .collect(),
            nulls: c.nulls.clone(),
        })
        .collect();
    (d, new_slots, remapped)
}

/// A tracer run on a case: the case's values where the draft knows them, a marked region everywhere else.
fn case_input(d: &Draft, slots: &[Slot], case: &Case) -> Input {
    let mut inp = discovery_input(&BTreeSet::new(), 0, true);
    let slot_of = |what: &dyn Fn(&SlotRef) -> bool| slots.iter().position(|s| what(&s.what));
    for (si, s) in d.scalars.iter().enumerate() {
        let bytes = match slot_of(&|w| matches!(w, SlotRef::Scalar(i) if *i == si)) {
            Some(k) => case.vals[k].clone(),
            None => vec![0u8; 8],
        };
        let word = |b: &[u8]| {
            let mut w = [0u8; 4];
            let n = b.len().min(4);
            w[..n].copy_from_slice(&b[..n]);
            u32::from_le_bytes(w)
        };
        match s.loc {
            Loc::Reg(i) => inp.regs[i] = word(&bytes),
            Loc::Stack(w) => {
                for (k, c) in bytes.chunks(4).enumerate().take(if s.kind == SK::F64 { 2 } else { 1 }) {
                    inp.stack[w + k] = word(c);
                }
            }
            Loc::Xmm(n) => {
                inp.xmm[n] = [0u8; 16];
                inp.xmm[n][..bytes.len().min(16)].copy_from_slice(&bytes[..bytes.len().min(16)]);
            }
            Loc::St0 => {}
        }
    }
    let rk_of = |bi: usize| d.blocks[bi].rk;
    for (bi, b) in d.blocks.iter().enumerate() {
        let null = case.nulls.contains(&bi);
        let ptr = if null { 0 } else { crate::fn_trace::region_ptr(rk_of(bi)) };
        match b.loc {
            Some(Loc::Reg(i)) => inp.regs[i] = ptr,
            Some(Loc::Stack(w)) => inp.stack[w] = ptr,
            _ => {}
        }
        if null {
            continue;
        }
        if let Some(k) = slot_of(&|w| matches!(w, SlotRef::Block(x) if *x == bi)) {
            inp.fields.push((b.rk, 0, case.vals[k].clone()));
        }
        for (fi, f) in b.fields.iter().enumerate() {
            match f.kind {
                FK::Ptr(c) if case.nulls.contains(&c) => inp.fields.push((b.rk, f.off, vec![0; 4])),
                FK::Ptr(_) => {}
                _ => {
                    if let Some(k) = slot_of(&|w| matches!(w, SlotRef::Field(x, y) if *x == bi && *y == fi)) {
                        inp.fields.push((b.rk, f.off, case.vals[k].clone()));
                    }
                }
            }
        }
    }
    inp.pokes = d.pokes.clone();
    for (gi, g) in d.globals.iter().enumerate() {
        if let Some(k) = slot_of(&|w| matches!(w, SlotRef::Global(x) if *x == gi)) {
            inp.pokes.push((g.addr, case.vals[k].clone()));
        }
    }
    inp
}

/// Draft the spec of the function at `va`: `(spec text, row)`; the text is `None` when no case returned.
pub fn draft(env: &mut Env, va: u32) -> Result<(Option<String>, Row), String> {
    let info = env.functions.get(&va).cloned().unwrap_or_default();
    if !env.functions.is_empty() && !env.functions.contains_key(&va) {
        return Ok((None, fail_row(va, "the address is not a function in the functions file".into())));
    }
    let body = match Body::decode(&env.image, va, info.size) {
        Ok(b) => b,
        Err(e) => return Ok((None, fail_row(va, e))),
    };
    env.set_discovery_stubs()?;
    let mut shape = discover(&mut env.tracer, &body)?;
    env.configure_services()?;
    let c = consts(&body, &env.image);
    // search, then run what the search found through the tracer: inputs only a found case reaches join the draft, and the search runs again
    let (mut d, mut slots, mut found);
    let mut iter = 0;
    loop {
        d = build_draft(&shape, &body, &info, &env.image);
        slots = slots_of(&d);
        let defaults = slot_defaults(&d, &slots, &env.image);
        found = search(&mut env.machine, &mut d, &slots, &defaults, &c, &body)?;
        iter += 1;
        if iter == 4 || (found.cases.is_empty() && found.probes.is_empty()) {
            break;
        }
        let before = shape.signature();
        for case in found.cases.iter().take(80).chain(found.probes.iter()) {
            let input = case_input(&d, &slots, case);
            let rep = env.tracer.run(body.va, (body.va, body.end()), &input)?;
            shape.absorb(&rep);
        }
        shape.tree = env.tracer.tree();
        if shape.signature() == before {
            break;
        }
    }
    if found.cases.is_empty() {
        let why = found.base_stop.as_ref().map(stop_name).or_else(|| shape.stops.iter().find(|s| **s != Stop::Returned).map(stop_name)).unwrap_or_else(|| "no run returned".into());
        let named = if !shape.fs.is_empty() { format!("reads fs: ({why})") } else { why };
        let globals: Vec<String> = shape.greads.iter().map(|(a, _, _)| format!("0x{a:08x}")).collect::<BTreeSet<_>>().into_iter().take(4).collect();
        let hint = if globals.is_empty() { String::new() } else { format!("; globals it reads: {}", globals.join(" ")) };
        let class = match found.base_stop.as_ref().or_else(|| shape.stops.first()) {
            Some(Stop::Left { import: Some(_), .. }) => "calls through an import: ".to_string(),
            Some(Stop::Left { target: 0, .. }) => format!("calls or jumps through a null pointer (the pointer is zero in the image{hint}): "),
            Some(Stop::Left { .. }) => "leaves the image through an address outside it (a SecuROM slot or a computed jump): ".to_string(),
            Some(Stop::Fault(t)) if t.contains(" at 0x0E0") => "jumps or calls to an address held in an input block (the emulator ran the block's bytes as code): ".to_string(),
            Some(Stop::Fault(t)) if t.contains("unmapped 0x0000") => format!("dereferences a null pointer (a pointer that is zero in the image or in a zeroed field{hint}): "),
            _ => String::new(),
        };
        let mut r = fail_row(va, format!("{class}{named}"));
        r.convention = d.convention.to_string();
        return Ok((None, r));
    }
    let (d, slots, pruned) = prune_globals(d, slots, found.cases.clone(), &env.image);
    let mut unsettled = d.unsettled.clone();
    for n in &found.notes {
        unsettled.insert(n.clone());
    }
    let layout_raw = if env.layout == "raw" { Some(env.image_path.clone()) } else { None };
    // the spec as it will be run: explicit cases, then generated ones as far as every row returns
    let mut explicit = pruned;
    let ladder: [Option<Gen>; 5] = [
        Some(Gen { count: 60, edges: true, int_range: None }),
        Some(Gen { count: 60, edges: false, int_range: Some((-1024, 1024)) }),
        Some(Gen { count: 40, edges: false, int_range: Some((-16, 16)) }),
        Some(Gen { count: 40, edges: false, int_range: Some((0, 8)) }),
        None,
    ];
    // a row holds every block's bytes in and out as hex: size the generation to the vectors limit before running it
    let row_bytes = 4 * d.blocks.iter().map(|b| b.size as usize).sum::<usize>() + 4 * d.globals.iter().map(|g| g.size as usize).sum::<usize>() + 400;
    let budget = VECTORS_LIMIT / row_bytes;
    if explicit.len() > budget / 2 {
        unsettled.insert(format!("the vectors file is limited to {VECTORS_LIMIT} bytes: {} of the {} searched cases are kept", (budget / 2).max(1), explicit.len()));
        explicit.truncate((budget / 2).max(1));
    }
    let ladder = ladder.map(|g| {
        g.map(|mut g| {
            let edge_rows = slots.len() * 13 + 20;
            if g.edges && edge_rows + explicit.len() + g.count > budget {
                g.edges = false;
            }
            g.count = g.count.min(budget.saturating_sub(explicit.len())).max(if budget > explicit.len() { 1 } else { 0 });
            g
        })
    });
    let mut chosen: Option<(String, Option<Gen>)> = None;
    let mut dropped = 0usize;
    let mut generate_note: Option<String> = None;
    'ladder: for (step, gen) in ladder.iter().enumerate() {
        for _attempt in 0..4 {
            let mut gen = *gen;
            if let Some(g) = gen.as_mut() {
                // keep the vectors file under the limit
                loop {
                    let text = emit(&d, &slots, &explicit, Some(*g), &Header { unsettled: &unsettled, info: &[], services: &env.services_text }, layout_raw.as_deref());
                    let (v, _) = vectors_on(&text, &mut env.machine, &env.image_sha, env.layout, &draft_ctx(&env.dump))?;
                    let _ = env.machine.take_trace();
                    if v.len() <= VECTORS_LIMIT || g.count == 0 {
                        break;
                    }
                    g.count /= 2;
                    if g.count < 4 {
                        g.count = 0;
                        g.edges = false;
                    }
                }
            }
            let text = emit(&d, &slots, &explicit, gen, &Header { unsettled: &unsettled, info: &[], services: &env.services_text }, layout_raw.as_deref());
            let (v, counts) = vectors_on(&text, &mut env.machine, &env.image_sha, env.layout, &draft_ctx(&env.dump))?;
            let _ = env.machine.take_trace();
            let total = counts.returned + counts.badstack + counts.fault + counts.left + counts.limit;
            if counts.returned == total && v.len() <= VECTORS_LIMIT {
                chosen = Some((text, gen));
                break 'ladder;
            }
            // explicit rows that do not return are dropped; a generated row that does not return moves down the ladder
            let rows: Vec<&str> = v.lines().filter(|l| !l.starts_with('#')).collect();
            let bad: Vec<usize> = rows.iter().filter_map(|r| { let f: Vec<&str> = r.split('\t').collect(); (f.get(1).copied() != Some("returned")).then(|| f[0].parse::<usize>().ok()).flatten() }).filter(|i| *i < explicit.len()).collect();
            if bad.is_empty() {
                if step + 1 == ladder.len() {
                    break 'ladder;
                }
                generate_note = Some(format!("generated cases did not all return at ladder step {step}: {}", ended(&counts)));
                continue 'ladder;
            }
            dropped += bad.len();
            let mut k = 0;
            explicit.retain(|_| {
                let keep = !bad.contains(&k);
                k += 1;
                keep
            });
            if explicit.is_empty() {
                break 'ladder;
            }
        }
    }
    let Some((text, chosen_gen)) = chosen else {
        return Ok((None, fail_row(va, "the drafted cases did not run clean under fn-vectors".into())));
    };
    if chosen_gen.is_none() {
        if let Some(n) = generate_note {
            unsettled.insert(format!("no generated cases: {n}"));
        }
    }
    // coverage and one-way branches of the final spec, from one traced run of it
    let _ = env.machine.take_trace();
    let (_, final_counts) = vectors_on(&text, &mut env.machine, &env.image_sha, env.layout, &draft_ctx(&env.dump))?;
    let trace = env.machine.take_trace();
    let executed: BTreeSet<u32> = trace.executed.iter().copied().filter(|a| body.insns.contains_key(a)).collect();
    let mut one_way: Vec<String> = Vec::new();
    for (a, i) in &body.insns {
        if i.flow_control() == FlowControl::ConditionalBranch && executed.contains(a) {
            let target = i.near_branch_target() as u32;
            let fall = a + i.len() as u32;
            let (t, f) = (trace.edges.contains(&(*a, target)), trace.edges.contains(&(*a, fall)));
            if t != f {
                one_way.push(format!("0x{a:08x}{}", if t { "(taken)" } else { "(falls through)" }));
            }
        }
    }
    for f in unexecuted_findings(&body, &executed, &d).into_iter().take(6) {
        unsettled.insert(f);
    }
    let pct = 100.0 * executed.len() as f64 / body.insns.len() as f64;
    let mut info_lines = vec![format!("coverage {}/{} instructions ({pct:.1}%) by the cases below and the generated ones", executed.len(), body.insns.len())];
    if !one_way.is_empty() {
        info_lines.push(format!("conditional branches seen one way only: {}", one_way.join(" ")));
    }
    if dropped > 0 {
        info_lines.push(format!("{dropped} searched cases did not return under fn-vectors and were dropped"));
    }
    info_lines.push(format!("search: {} runs, {} cases", found.runs, found.cases.len()));
    let mut text = emit(&d, &slots, &explicit, chosen_gen, &Header { unsettled: &unsettled, info: &info_lines, services: &env.services_text }, layout_raw.as_deref());
    // the header changed, nothing else: the run above is the final run
    let (final_vec, _) = vectors_on(&text, &mut env.machine, &env.image_sha, env.layout, &draft_ctx(&env.dump))?;
    let _ = env.machine.take_trace();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    let row = Row {
        va,
        convention: d.convention.to_string(),
        pops: d.pops.to_string(),
        inputs: describe_inputs(&d),
        blocks: d.blocks.len().to_string(),
        outputs: describe_outputs(&d),
        cases: final_vec.lines().filter(|l| !l.starts_with('#')).count().to_string(),
        coverage: format!("{pct:.1}"),
        unsettled: unsettled.len(),
        ended: ended(&final_counts),
        note: String::new(),
    };
    Ok((Some(text), row))
}

fn read_list(path: &Path) -> Result<Vec<u32>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let first = line.split('\t').next().unwrap_or("").trim();
        if first.is_empty() {
            continue;
        }
        match parse_hex(first) {
            Some(v) => out.push(v),
            None if n == 0 && first == "va" => {}
            None => return Err(format!("{}:{}: {first:?} is not an address", path.display(), n + 1)),
        }
    }
    Ok(out)
}

pub fn run(args: &[String]) -> Result<(), String> {
    let (mut va, mut image, mut functions, mut out, mut list, mut out_dir) = (None, None, None, None, None, None);
    let (mut services, mut dump): (Option<PathBuf>, Option<PathBuf>) = (None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--services" => services = Some(PathBuf::from(it.next().ok_or("--services needs a path")?)),
            "--dump" => dump = Some(PathBuf::from(it.next().ok_or("--dump needs a path")?)),
            "--image" => image = Some(PathBuf::from(it.next().ok_or("--image needs a path")?)),
            "--functions" => functions = Some(PathBuf::from(it.next().ok_or("--functions needs a path")?)),
            "--out" => out = Some(PathBuf::from(it.next().ok_or("--out needs a path")?)),
            "--list" => list = Some(PathBuf::from(it.next().ok_or("--list needs a path")?)),
            "--out-dir" => out_dir = Some(PathBuf::from(it.next().ok_or("--out-dir needs a path")?)),
            s if s.starts_with("--") => return Err(format!("no option {s}; {USAGE}")),
            s if va.is_none() => va = Some(parse_hex(s).ok_or_else(|| format!("{s:?} is not an address; {USAGE}"))?),
            _ => return Err(USAGE.into()),
        }
    }
    let image = image.ok_or(USAGE)?;
    match (va, list) {
        (Some(va), None) => {
            let wanted: BTreeSet<u32> = [va].into_iter().collect();
            let mut env = Env::open(&image, functions.as_deref(), &wanted)?.with_services(services.as_deref(), dump)?;
            let (text, row) = draft(&mut env, va)?;
            eprint!("{}{}", Row::HEADER, row.line());
            match text {
                Some(t) => match out {
                    Some(p) => std::fs::write(&p, t).map_err(|e| format!("write {}: {e}", p.display()))?,
                    None => print!("{t}"),
                },
                None => return Err(row.note),
            }
            Ok(())
        }
        (None, Some(list)) => {
            let dir = out_dir.ok_or(USAGE)?;
            std::fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
            let vas = read_list(&list)?;
            let wanted: BTreeSet<u32> = vas.iter().copied().collect();
            let mut env = Env::open(&image, functions.as_deref(), &wanted)?.with_services(services.as_deref(), dump)?;
            let mut table = String::from(Row::HEADER);
            for va in vas {
                let (text, row) = match draft(&mut env, va) {
                    Ok(r) => r,
                    Err(e) => (None, fail_row(va, format!("the draft stopped: {e}"))),
                };
                let path = dir.join(format!("{va:08x}.yaml"));
                match text {
                    Some(t) => std::fs::write(&path, t).map_err(|e| format!("write {}: {e}", path.display()))?,
                    None => {
                        if path.exists() {
                            std::fs::remove_file(&path).map_err(|e| format!("remove {}: {e}", path.display()))?;
                        }
                    }
                }
                eprint!("{}", row.line());
                table.push_str(&row.line());
            }
            let t = dir.join("fn_spec.tsv");
            std::fs::write(&t, table).map_err(|e| format!("write {}: {e}", t.display()))?;
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: u32 = 0x0040_0000;

    /// A raw image holding the hand-assembled functions the tests draft specs of.
    fn image() -> MappedImage {
        let mut b = vec![0u8; 0x3000];
        let mut put = |at: u32, code: &[u8]| {
            let o = (at - BASE) as usize;
            b[o..o + code.len()].copy_from_slice(code);
        };
        // thiscall: mov eax,ecx; add eax,5; ret
        put(0x0040_1000, &[0x8B, 0xC1, 0x83, 0xC0, 0x05, 0xC3]);
        // push esi; mov esi,[esp+8]; mov eax,esi; pop esi; ret   (esi is saved, not an input)
        put(0x0040_1020, &[0x56, 0x8B, 0x74, 0x24, 0x08, 0x8B, 0xC6, 0x5E, 0xC3]);
        // mov eax,[esp+4]; mov eax,[eax+4]; mov eax,[eax+8]; ret   (two levels of pointer)
        put(0x0040_1040, &[0x8B, 0x44, 0x24, 0x04, 0x8B, 0x40, 0x04, 0x8B, 0x40, 0x08, 0xC3]);
        // mov eax,[esp+4]; cmp eax,0x1234; jne +6; mov eax,1; ret; xor eax,eax; ret
        put(0x0040_1060, &[0x8B, 0x44, 0x24, 0x04, 0x3D, 0x34, 0x12, 0x00, 0x00, 0x75, 0x06, 0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3, 0x33, 0xC0, 0xC3]);
        // fld dword [esp+4]; fadd st0,st0; ret   (the result is st0)
        put(0x0040_1080, &[0xD9, 0x44, 0x24, 0x04, 0xD8, 0xC0, 0xC3]);
        // mov eax,[esp+4]; mov dword [eax+4],7; ret 4   (stdcall, writes through a pointer)
        put(0x0040_10A0, &[0x8B, 0x44, 0x24, 0x04, 0xC7, 0x40, 0x04, 0x07, 0x00, 0x00, 0x00, 0xC2, 0x04, 0x00]);
        // call [0x00402010]; ret   (leaves the image through an import)
        put(0x0040_10C0, &[0xFF, 0x15, 0x10, 0x20, 0x40, 0x00, 0xC3]);
        // mov eax,fs:[0x18]; ret
        put(0x0040_10E0, &[0x64, 0xA1, 0x18, 0x00, 0x00, 0x00, 0xC3]);
        // mov eax,[0x00402000]; mov [0x00402004],eax; ret   (a global read and a global written)
        put(0x0040_1100, &[0xA1, 0x00, 0x20, 0x40, 0x00, 0xA3, 0x04, 0x20, 0x40, 0x00, 0xC3]);
        // cmp dword [0x00402000],5; jne +6; mov eax,1; ret; xor eax,eax; ret   (a global that picks the path)
        put(0x0040_1120, &[0x83, 0x3D, 0x00, 0x20, 0x40, 0x00, 0x05, 0x75, 0x06, 0xB8, 0x01, 0x00, 0x00, 0x00, 0xC3, 0x33, 0xC0, 0xC3]);
        // push 0x402100; call [0x00402020]; mov eax,[esp+4]; ret   (EnterCriticalSection, then an input)
        put(0x0040_1140, &[0x68, 0x00, 0x21, 0x40, 0x00, 0xFF, 0x15, 0x20, 0x20, 0x40, 0x00, 0x8B, 0x44, 0x24, 0x04, 0xC3]);
        b[0x2020..0x2024].copy_from_slice(&0x7777_1000u32.to_le_bytes());
        let mut image = MappedImage::raw(BASE, &b);
        image.imports.push((0x7777_0000, "kernel32.dll!Sleep".to_string()));
        image.imports.push((0x7777_1000, "KERNEL32.dll!EnterCriticalSection".to_string()));
        image.slots.push((BASE + 0x2010, "kernel32.dll!Sleep".to_string()));
        image.slots.push((BASE + 0x2020, "KERNEL32.dll!EnterCriticalSection".to_string()));
        image
    }

    fn env_for() -> Env {
        let mut bytes = vec![0u8; 0x3000];
        let img = image();
        bytes.copy_from_slice(&img.runs[0].1[..0x3000]);
        bytes[0x2010..0x2014].copy_from_slice(&0x7777_0000u32.to_le_bytes());
        let mut image = MappedImage::raw(BASE, &bytes);
        image.imports.push((0x7777_0000, "kernel32.dll!Sleep".to_string()));
        image.imports.push((0x7777_1000, "KERNEL32.dll!EnterCriticalSection".to_string()));
        image.slots.push((BASE + 0x2010, "kernel32.dll!Sleep".to_string()));
        image.slots.push((BASE + 0x2020, "KERNEL32.dll!EnterCriticalSection".to_string()));
        let tracer = Tracer::new(&image, vec![(BASE + 0x2000, BASE + 0x3000)]).unwrap();
        let mut machine = Machine::new(&image).unwrap();
        machine.trace_on().unwrap();
        Env { image, image_sha: "00".into(), layout: "raw", image_path: PathBuf::from("/nonexistent/image.bin"), tracer, machine, functions: BTreeMap::new(), services_text: String::new(), service_keys: None, dump: None }
    }

    #[test]
    fn fn_a_call_through_a_modelled_import_is_refused_until_the_draft_runs_under_services() {
        let mut env = env_for();
        let (t, r) = draft(&mut env, 0x0040_1140).expect("draft");
        assert!(t.is_none() && r.note.contains("calls through an import") && r.note.contains("EnterCriticalSection"), "{}", r.note);
        let dir = std::env::temp_dir().join("fn_spec_services_test");
        std::fs::create_dir_all(&dir).unwrap();
        let keys = dir.join("keys.yaml");
        std::fs::write(&keys, "imports: auto\n").unwrap();
        let mut env = env_for().with_services(Some(&keys), None).unwrap();
        let (t, r) = draft(&mut env, 0x0040_1140).expect("draft");
        let t = t.unwrap_or_else(|| panic!("no spec: {}", r.note));
        assert!(t.contains("imports: auto"), "the spec carries the keys it ran under: {t}");
        assert!(r.ended.starts_with("returned=") && r.ended.contains("left=0"), "{}", r.ended);
        assert!(r.inputs.contains("s0:int"), "the stack argument read after the call is named: {}", r.inputs);
        assert!(t.contains("discovery went through KERNEL32.dll!EnterCriticalSection without running it"), "the draft says discovery did not run the call: {t}");
    }

    fn drafted(va: u32) -> (String, Row) {
        let mut env = env_for();
        let (t, r) = draft(&mut env, va).expect("draft");
        (t.unwrap_or_else(|| panic!("no spec: {}", r.note)), r)
    }

    #[test]
    fn fn_a_register_argument_is_found_and_the_convention_follows() {
        let (t, r) = drafted(0x0040_1000);
        assert_eq!(r.convention, "thiscall", "{t}");
        assert!(r.inputs.contains("ecx:int"), "{}", r.inputs);
        assert!(t.contains("capture: [eax]"), "{t}");
        assert_eq!(r.coverage, "100.0");
    }

    #[test]
    fn fn_a_saved_register_is_not_an_input() {
        let (t, r) = drafted(0x0040_1020);
        assert_eq!(r.convention, "cdecl", "{t}");
        assert_eq!(r.inputs, "s0:int", "{t}");
        assert!(!t.contains("esi"), "{t}");
    }

    #[test]
    fn fn_a_two_level_pointer_gets_a_block_and_a_heap() {
        let (t, r) = drafted(0x0040_1040);
        assert_eq!(r.blocks, "2", "{t}");
        assert!(t.contains("kind: ptr, to: s0_4"), "{t}");
        assert!(t.contains("name: s0_4, kind: heap, size: 0x10"), "{t}");
        assert!(r.ended.starts_with("returned="), "{t}");
        assert!(r.ended.contains("fault=0"), "{t}");
    }

    #[test]
    fn fn_a_branch_on_a_compared_constant_is_taken_by_a_case() {
        let (t, r) = drafted(0x0040_1060);
        assert_eq!(r.coverage, "100.0", "{t}");
        assert!(t.contains("s0: 4660"), "the compared 0x1234 is a case value: {t}");
        assert!(!t.contains("one way"), "{t}");
    }

    #[test]
    fn fn_an_x87_return_is_captured_from_st0() {
        let (t, _) = drafted(0x0040_1080);
        assert!(t.contains("capture: [st0]"), "{t}");
        assert!(t.contains("kind: f32"), "{t}");
    }

    #[test]
    fn fn_a_stdcall_return_with_a_written_block_pops_its_arguments() {
        let (t, r) = drafted(0x0040_10A0);
        assert_eq!(r.convention, "stdcall", "{t}");
        assert_eq!(r.pops, "4");
        assert!(t.contains("\"out:s0\""), "{t}");
    }

    #[test]
    fn fn_a_global_written_is_captured_and_one_only_read_stays_as_the_image_has_it() {
        let (t, _) = drafted(0x0040_1100);
        assert!(t.contains("\"mem:0x00402004:4\""), "{t}");
        assert!(t.contains("poke: [{address: 0x00402000, bytes: \"00000000\"}]"), "{t}");
        assert!(!t.contains("kind: global"), "no case changes the word it reads: {t}");
    }

    #[test]
    fn fn_a_global_that_picks_the_path_is_an_input_named_by_its_address() {
        let (t, r) = drafted(0x0040_1120);
        assert!(t.contains("name: g_00402000, kind: global, address: 0x00402000, size: 4"), "{t}");
        assert!(t.contains("g_00402000: \"05000000\""), "the compared 5 is a case value: {t}");
        assert_eq!(r.coverage, "100.0", "{t}");
    }

    #[test]
    fn fn_a_call_through_an_import_is_a_named_failure() {
        let mut env = env_for();
        let (t, r) = draft(&mut env, 0x0040_10C0).unwrap();
        assert!(t.is_none());
        assert!(r.note.contains("calls through an import") && r.note.contains("kernel32.dll!Sleep"), "{}", r.note);
    }

    #[test]
    fn fn_a_read_of_fs_is_a_named_failure() {
        let mut env = env_for();
        let (t, r) = draft(&mut env, 0x0040_10E0).unwrap();
        assert!(t.is_none());
        assert!(r.note.contains("fs:"), "{}", r.note);
    }

    #[test]
    fn fn_the_same_function_gives_the_same_spec() {
        let a = drafted(0x0040_1060).0;
        let b = drafted(0x0040_1060).0;
        assert_eq!(a, b);
    }
}
