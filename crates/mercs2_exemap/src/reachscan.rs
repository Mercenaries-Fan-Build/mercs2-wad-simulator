//! What the bytes of an image say about reachability, for [`crate::reach`]: a decoder that reads a
//! function's own code and the data objects its operands name.
//!
//! * [`CodeMap`]: the mapped sections of the image by virtual address.
//! * [`decode_function`]: recursive descent from a start over `iced-x86`. It follows fall-through and direct
//!   branch targets, reads a switch's jump table (the entry count from the `cmp reg, N` before it), and stops
//!   at `ret`, `int3`, an invalid instruction and at the start of another function. Direct `call`/`jmp` to
//!   another start and every 32-bit immediate or displacement that falls in the image are its [`Operands`].
//! * [`DataIndex`]: the data addresses the image names (code operands and aligned data dwords that point into
//!   data). A data object runs from a named address to the next named address, capped; its aligned dwords are
//!   what [`crate::reach`]'s `table` and `data-chain` edges read.

use std::collections::{BTreeSet, HashMap, HashSet};

use iced_x86::{Decoder, DecoderOptions, FlowControl, Instruction, MemorySize, Mnemonic, OpKind, Register};

/// One mapped section.
#[derive(Clone, Debug)]
pub struct Sec {
    pub name: String,
    pub start: u32,
    pub exec: bool,
    pub bytes: Vec<u8>,
}

impl Sec {
    pub fn end(&self) -> u32 {
        self.start + self.bytes.len() as u32
    }
}

/// The image's sections by virtual address.
#[derive(Clone, Default)]
pub struct CodeMap {
    pub secs: Vec<Sec>,
}

impl std::fmt::Debug for CodeMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CodeMap({} sections)", self.secs.len())
    }
}

impl CodeMap {
    /// The sections of a parsed image, each over `max(virtual size, raw size)` bytes, zero past the raw data.
    pub fn from_image(img: &crate::image::Image) -> CodeMap {
        let base = img.pe.image_base;
        let data = img.bytes();
        let mut secs: Vec<Sec> = img
            .pe
            .sections
            .iter()
            .map(|s| {
                let len = s.vsize.max(s.raw_size) as usize;
                let mut bytes = vec![0u8; len];
                let n = (s.raw_size as usize).min(len);
                let from = s.raw_ptr as usize;
                bytes[..n].copy_from_slice(&data[from..from + n]);
                Sec { name: s.name.clone(), start: base + s.vaddr, exec: s.characteristics & 0x2000_0000 != 0, bytes }
            })
            .collect();
        secs.sort_by_key(|s| s.start);
        CodeMap { secs }
    }

    pub fn sec(&self, a: u32) -> Option<&Sec> {
        let i = self.secs.partition_point(|s| s.start <= a);
        i.checked_sub(1).map(|i| &self.secs[i]).filter(|s| a < s.end())
    }

    pub fn is_exec(&self, a: u32) -> bool {
        self.sec(a).is_some_and(|s| s.exec)
    }

    /// An address in a section that is not executable.
    pub fn is_data(&self, a: u32) -> bool {
        self.sec(a).is_some_and(|s| !s.exec)
    }

    pub fn mapped(&self, a: u32) -> bool {
        self.sec(a).is_some()
    }

    pub fn u32_at(&self, a: u32) -> Option<u32> {
        let s = self.sec(a)?;
        let k = (a - s.start) as usize;
        s.bytes.get(k..k + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Up to `len` bytes at `a`, cut at the end of the section.
    pub fn slice(&self, a: u32, len: usize) -> Option<&[u8]> {
        let s = self.sec(a)?;
        let k = (a - s.start) as usize;
        Some(&s.bytes[k..(k + len).min(s.bytes.len())])
    }
}

/// What a function's code holds, in the order decoded.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Operands {
    /// `call rel32` (site, target).
    pub calls: Vec<(u32, u32)>,
    /// `jmp`/`jcc` to another function's start, outside the function's own flow (site, target); and the
    /// targets of a recovered switch table that are function starts.
    pub jumps: Vec<(u32, u32)>,
    /// 32-bit immediates and displacements in the image that are not branch targets (site, value).
    pub values: Vec<(u32, u32)>,
    /// The ones of `values` that are `imm32` operands (not a memory displacement, which reads the address).
    pub imms: Vec<(u32, u32)>,
    /// Instructions that failed to decode, and switch tables read.
    pub invalid: u32,
    pub switch_tables: u32,
    /// Direct `jmp` targets that left the function's flow and are no function start (site, target).
    pub strays: Vec<(u32, u32)>,
    /// Return addresses of `push R; jmp X` (SecuROM's call idiom, X a direct target or a slot): (site, R).
    pub returns: Vec<(u32, u32)>,
    /// Every `jmp [slot]` (an unconditional jump through an absolute address; a SecuROM thunk is one): (site, slot).
    pub slots: Vec<(u32, u32)>,
    /// The bytes of the instructions read, as merged `[start, end)` ranges.
    pub ranges: Vec<(u32, u32)>,
    /// Every `jcc rel` target (site, target), whether or not it stays in the function.
    pub conditionals: Vec<(u32, u32)>,
    /// Displacements of memory operands that read bytes, words or floats (site, value): the base of a table of
    /// scalars, which holds no pointers, so it is not in `values`.
    pub scalars: Vec<(u32, u32)>,
}

const MAX_INSTR: usize = 200_000;

/// Decode the function at `va`. `is_start(a)` says `a` begins another function (for an address that is itself
/// a start, only `va` is exempt).
pub fn decode_function(code: &CodeMap, va: u32, is_start: &dyn Fn(u32) -> bool) -> Operands {
    let mut out = Operands::default();
    let Some(home) = code.sec(va) else { return out };
    let (hs, he) = (home.start, home.end());
    let mut seen: HashSet<u32> = HashSet::new();
    let mut lens: Vec<(u32, u32)> = Vec::new();
    let mut work: Vec<u32> = vec![va];
    let mut last_cmp: Option<u32> = None;
    let mut instr = Instruction::default();
    let in_image = |a: u32| code.mapped(a);
    while let Some(mut a) = work.pop() {
        let mut pushed: Option<u32> = None;
        // The `push imm32` before the one right before this instruction (`push R; push X; ret`).
        let mut pushed_before: Option<u32> = None;
        loop {
            // `push imm32` right before this instruction (SecuROM's `push R; jmp X` call).
            let prev_push = pushed.take();
            let prev_before = pushed_before.take();
            if seen.len() > MAX_INSTR || a < hs || a >= he || seen.contains(&a) {
                break;
            }
            if a != va && is_start(a) {
                break;
            }
            let Some(bytes) = code.slice(a, 15) else { break };
            let mut d = Decoder::with_ip(32, bytes, a as u64, DecoderOptions::NONE);
            d.decode_out(&mut instr);
            if instr.is_invalid() {
                out.invalid += 1;
                break;
            }
            seen.insert(a);
            lens.push((a, instr.len() as u32));
            let next = a.wrapping_add(instr.len() as u32);
            let site = a;
            // Operand values.
            for i in 0..instr.op_count() {
                match instr.op_kind(i) {
                    OpKind::Immediate32 => {
                        let v = instr.immediate(i) as u32;
                        if in_image(v) {
                            out.values.push((site, v));
                            out.imms.push((site, v));
                        }
                    }
                    OpKind::Memory if instr.memory_displ_size() == 4 || (instr.memory_displ_size() == 8 && instr.memory_base() == Register::None) => {
                        let v = instr.memory_displacement64() as u32;
                        if in_image(v) {
                            // A pointer is read as a dword (or its address is taken); a byte, word or float read
                            // names a table of scalars, whose dwords are no addresses.
                            if matches!(instr.memory_size(), MemorySize::Unknown | MemorySize::UInt32 | MemorySize::Int32 | MemorySize::DwordOffset) {
                                out.values.push((site, v));
                            } else {
                                out.scalars.push((site, v));
                            }
                        }
                    }
                    _ => {}
                }
            }
            if instr.mnemonic() == Mnemonic::Cmp && instr.op_count() == 2 && matches!(instr.op1_kind(), OpKind::Immediate8to32 | OpKind::Immediate32 | OpKind::Immediate8) {
                let v = instr.immediate(1) as u32;
                last_cmp = Some(v);
            }
            if instr.mnemonic() == Mnemonic::Push && instr.op0_kind() == OpKind::Immediate32 {
                pushed = Some(instr.immediate(0) as u32).filter(|r| code.is_exec(*r));
                pushed_before = prev_push;
            }
            match instr.flow_control() {
                FlowControl::Next => {}
                FlowControl::Call => {
                    if instr.op0_kind() == OpKind::NearBranch32 {
                        out.calls.push((site, instr.near_branch_target() as u32));
                    }
                }
                FlowControl::UnconditionalBranch | FlowControl::ConditionalBranch => {
                    let t = instr.near_branch_target() as u32;
                    if instr.flow_control() == FlowControl::ConditionalBranch && instr.op0_kind() == OpKind::NearBranch32 {
                        out.conditionals.push((site, t));
                    }
                    if let (FlowControl::UnconditionalBranch, true, Some(r)) = (instr.flow_control(), instr.op0_kind() == OpKind::NearBranch32, prev_push) {
                        // `push R; jmp X` is a call of X that returns to R.
                        out.calls.push((site, t));
                        if is_start(r) || r < hs || r >= he {
                            out.returns.push((site, r));
                        } else {
                            work.push(r);
                        }
                        break;
                    }
                    if instr.op0_kind() == OpKind::NearBranch32 {
                        if t != va && is_start(t) {
                            out.jumps.push((site, t));
                        } else if t >= hs && t < he {
                            work.push(t);
                        } else if in_image(t) {
                            out.strays.push((site, t));
                        }
                    }
                    if instr.flow_control() == FlowControl::UnconditionalBranch {
                        break;
                    }
                }
                FlowControl::IndirectBranch => {
                    let absolute = instr.op0_kind() == OpKind::Memory && instr.memory_base() == Register::None && instr.memory_index() == Register::None;
                    if absolute && prev_push.is_none() {
                        out.slots.push((site, instr.memory_displacement64() as u32));
                    }
                    if let (true, Some(r)) = (instr.op0_kind() == OpKind::Memory && instr.memory_index() == Register::None, prev_push) {
                        // `push R; jmp [slot]`: a call through a slot (an import) that returns to R.
                        if is_start(r) || r < hs || r >= he {
                            out.returns.push((site, r));
                        } else {
                            work.push(r);
                        }
                        break;
                    }
                    // `jmp [table + reg*4]`: the entries are branch targets of this function.
                    if instr.op0_kind() == OpKind::Memory && instr.memory_base() == Register::None && instr.memory_index() != Register::None && instr.memory_index_scale() == 4 {
                        let table = instr.memory_displacement64() as u32;
                        let n = last_cmp.filter(|n| *n < 4096).map_or(512, |n| n + 1);
                        out.switch_tables += 1;
                        for k in 0..n {
                            let Some(t) = code.u32_at(table.wrapping_add(4 * k)) else { break };
                            if t < hs || t >= he {
                                break;
                            }
                            if is_start(t) && t != va {
                                out.jumps.push((site, t));
                            } else {
                                work.push(t);
                            }
                        }
                    }
                    break;
                }
                FlowControl::Return if instr.op_count() == 0 && prev_push.is_some() => {
                    let r = prev_push.unwrap_or(0);
                    if let Some(back) = prev_before {
                        // `push R; push X; ret` is a call of X that returns to R.
                        out.calls.push((site, r));
                        if is_start(back) || back < hs || back >= he {
                            out.returns.push((site, back));
                        } else {
                            work.push(back);
                        }
                        break;
                    }
                    // `push R; ret` is a jump to R.
                    if r != va && is_start(r) {
                        out.jumps.push((site, r));
                    } else if r >= hs && r < he {
                        work.push(r);
                    } else {
                        out.strays.push((site, r));
                    }
                    break;
                }
                FlowControl::Return | FlowControl::Exception => break,
                FlowControl::Interrupt if instr.mnemonic() == Mnemonic::Int3 => break,
                _ => {}
            }
            a = next;
        }
    }
    // The bytes of the instructions read, as merged ranges.
    lens.sort_unstable();
    for (a, n) in lens {
        match out.ranges.last_mut() {
            Some(r) if r.1 >= a => r.1 = r.1.max(a + n),
            _ => out.ranges.push((a, a + n)),
        }
    }
    out
}

/// The hex operands (`0x…`) of a `dump-disasm` listing's instruction lines that are no branch target: (site,
/// value), in the image. `call`/`jmp` targets are the listing's edges ([`crate::reach::listing_edges`]).
pub fn listing_operands(listing: &str, in_image: &dyn Fn(u32) -> bool) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for l in listing.lines() {
        let t = l.trim_start();
        let Some((addr, ins)) = t.split_once(": ") else { continue };
        if addr.is_empty() || !addr.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let Ok(site) = u32::from_str_radix(addr, 16) else { continue };
        let mnemonic = ins.split_whitespace().next().unwrap_or("");
        let branch = mnemonic == "call" || mnemonic.starts_with('j');
        let mut rest = ins;
        while let Some(i) = rest.find("0x") {
            let digits: String = rest[i + 2..].chars().take_while(char::is_ascii_hexdigit).collect();
            rest = &rest[i + 2 + digits.len()..];
            if branch && !ins.contains('[') {
                continue;
            }
            if let Ok(v) = u32::from_str_radix(&digits, 16) {
                if digits.len() >= 6 && in_image(v) {
                    out.push((site, v));
                }
            }
        }
    }
    out
}

/// The data addresses the image names, and how long an object is.
#[derive(Clone, Debug, Default)]
pub struct DataIndex {
    /// Every named data address (code operand, aligned data dword into data, boundary).
    pub named: BTreeSet<u32>,
    /// The longest an object runs when no named address follows it.
    pub cap: u32,
    /// Ranges (`[start, end)`) of reviewed function tables ([`crate::functiontables`]): each is one object, whatever
    /// addresses inside it something names.
    pub declared: Vec<(u32, u32)>,
}

impl DataIndex {
    /// The extent `[a, end)` of the object at `a`: to the next named address, the end of its section or the cap.
    pub fn extent(&self, code: &CodeMap, a: u32) -> Option<(u32, u32)> {
        if let Some(&(s, e)) = self.declared.iter().find(|d| d.0 <= a && a < d.1) {
            return Some((s, e));
        }
        let s = code.sec(a)?;
        let mut end = s.end().min(a.saturating_add(self.cap));
        if let Some(&n) = self.named.range(a + 1..).next() {
            end = end.min(n);
        }
        Some((a, end))
    }

    /// The start of the object that holds `a`: the last named address at or before it, if the extent reaches it.
    pub fn object_of(&self, code: &CodeMap, a: u32) -> Option<u32> {
        let &s = self.named.range(..=a).next_back()?;
        let (_, end) = self.extent(code, s)?;
        (a < end).then_some(s)
    }

    /// Build the index. `operands` are the values code names; boundaries are extra starts (vtables, the slot
    /// before a vtable).
    pub fn build(code: &CodeMap, operands: impl Iterator<Item = u32>, boundaries: impl Iterator<Item = u32>, cap: u32) -> DataIndex {
        let mut named = BTreeSet::new();
        for v in operands {
            if code.is_data(v) {
                named.insert(v);
            }
        }
        for b in boundaries {
            if code.is_data(b) {
                named.insert(b);
            }
        }
        for s in code.secs.iter().filter(|s| !s.exec) {
            named.insert(s.start);
            let mut k = 0;
            while k + 4 <= s.bytes.len() {
                let v = u32::from_le_bytes([s.bytes[k], s.bytes[k + 1], s.bytes[k + 2], s.bytes[k + 3]]);
                if code.is_data(v) {
                    named.insert(v);
                }
                k += 4;
            }
        }
        DataIndex { named, cap, declared: Vec::new() }
    }
}

/// How a reference to a function start was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RefKind {
    Call,
    Jump,
    Operand,
    /// An aligned dword of a data section.
    Dword,
    /// The 4 address bytes at an unaligned place or in a code section: not an edge, counted.
    Window,
}

/// A reference in the bytes to an address: its kind, where, and the function (or object start) it sits in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ref {
    pub kind: RefKind,
    pub site: u32,
    pub owner: u32,
}

/// Everything read from the image once.
#[derive(Clone, Debug, Default)]
pub struct Scan {
    pub code: CodeMap,
    pub data: DataIndex,
    /// Operands of every `.text` function in the export.
    pub ops: HashMap<u32, Operands>,
    /// The `.text` section's range.
    pub text: (u32, u32),
    /// References to each function start of the export found in the bytes (calls, jumps, operands decoded
    /// from `.text` functions; every aligned dword of a data section).
    pub refs: HashMap<u32, Vec<Ref>>,
    /// Function starts whose 4 address bytes occur anywhere in the image at any alignment (a count of windows).
    pub windows: HashMap<u32, u32>,
    /// Aligned dwords of a data section holding the C++ exception FuncInfo magic (`0x19930520..22`).
    pub funcinfos: Vec<u32>,
    /// The export's function starts.
    pub starts: BTreeSet<u32>,
    /// Accept a code address that is no export function when a live table, a chain or an operand holds it and it
    /// satisfies [`Scan::looks_like_start`] (`table-code`, `data-chain-code`, `eh-funclet-code`,
    /// `takes-address-code`). Off only to measure what those edges add.
    pub code_pointers: bool,
    /// In-memory images of the same build captured from the running game (raw layout from the image base):
    /// read only for the words of SecuROM slots, which the running game writes.
    pub runtime: Vec<Vec<u8>>,
    pub image_base: u32,
}

impl Scan {
    /// Read the image: decode every export function in `.text`, then index the data.
    pub fn build(code: CodeMap, starts: &BTreeSet<u32>, text_funcs: &[u32], boundaries: &[u32], cap: u32, entry: u32) -> Scan {
        let text = code.sec(entry).map_or((0, 0), |s| (s.start, s.end()));
        let lo = code.secs.first().map_or(0, |s| s.start);
        let is_start = |a: u32| starts.contains(&a);
        let mut ops: HashMap<u32, Operands> = HashMap::new();
        for &va in text_funcs {
            ops.insert(va, decode_function(&code, va, &is_start));
        }
        let data = DataIndex::build(&code, ops.values().flat_map(|o| o.values.iter().map(|v| v.1)), boundaries.iter().copied(), cap);
        let mut refs: HashMap<u32, Vec<Ref>> = HashMap::new();
        for (&va, o) in &ops {
            for &(site, t) in &o.calls {
                if starts.contains(&t) {
                    refs.entry(t).or_default().push(Ref { kind: RefKind::Call, site, owner: va });
                }
            }
            for &(site, t) in &o.jumps {
                refs.entry(t).or_default().push(Ref { kind: RefKind::Jump, site, owner: va });
            }
            for &(site, v) in &o.values {
                if starts.contains(&v) && v != va {
                    refs.entry(v).or_default().push(Ref { kind: RefKind::Operand, site, owner: va });
                }
            }
        }
        let mut windows: HashMap<u32, u32> = HashMap::new();
        let mut funcinfos: Vec<u32> = Vec::new();
        for s in &code.secs {
            let b = &s.bytes;
            if b.len() < 4 {
                continue;
            }
            for k in 0..=b.len() - 4 {
                let v = u32::from_le_bytes([b[k], b[k + 1], b[k + 2], b[k + 3]]);
                if (0x1993_0520..=0x1993_0522).contains(&v) && !s.exec && k % 4 == 0 {
                    funcinfos.push(s.start + k as u32);
                }
                if v < lo || !starts.contains(&v) {
                    continue;
                }
                *windows.entry(v).or_default() += 1;
                let site = s.start + k as u32;
                if !s.exec && k % 4 == 0 {
                    let owner = data.object_of(&code, site).unwrap_or(site);
                    refs.entry(v).or_default().push(Ref { kind: RefKind::Dword, site, owner });
                }
            }
        }
        Scan { code, data, ops, text, refs, windows, funcinfos, starts: starts.clone(), code_pointers: true, runtime: Vec::new(), image_base: lo }
    }

    /// Hold each `(start, end, _)` range ([`crate::functiontables`]) as one data object.
    pub fn declare(&mut self, tables: &[(u32, u32, String)]) {
        for t in tables {
            self.data.declared.push((t.0, t.1));
            self.data.named.insert(t.0);
        }
    }

    /// The dword at `a` in the `i`th in-memory image.
    pub fn runtime_u32(&self, i: usize, a: u32) -> Option<u32> {
        let b = self.runtime.get(i)?;
        let k = a.checked_sub(self.image_base)? as usize;
        b.get(k..k + 4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
    }

    pub fn in_text(&self, a: u32) -> bool {
        a >= self.text.0 && a < self.text.1
    }

    /// `a` is where the compiler starts a function: in `.text`, 16-aligned, right after padding (`int3`,
    /// `nop`) or a `ret` / `ret imm16`, the instruction there decodes, and an export function starts within
    /// 0x2000 bytes (`.text` also holds data tables, where no function of the export lies). The export's own `.text` function
    /// starts are measured against this rule by [`Scan::start_rule_recall`].
    pub fn looks_like_start(&self, a: u32) -> bool {
        self.start_shape(a) && self.near_start(a, &BTreeSet::new())
    }

    /// An export function, or an address of `extra` (code the walk has reached), starts within 0x2000 bytes of `a`.
    pub fn near_start(&self, a: u32, extra: &BTreeSet<u32>) -> bool {
        let r = a.saturating_sub(0x2000)..=a.saturating_add(0x2000);
        self.starts.range(r.clone()).next().is_some() || extra.range(r).next().is_some()
    }

    /// [`Scan::looks_like_start`] without the distance to a function: in `.text`, 16-aligned, after padding or a
    /// `ret`, not the head of a pointer table, and the instruction there decodes.
    pub fn start_shape(&self, a: u32) -> bool {
        if !self.in_text(a) || !a.is_multiple_of(16) || !self.in_text(a - 3) {
            return false;
        }
        // Three dwords in a row that are all addresses in this section are a table of pointers (a switch's jump
        // table, a list of callbacks), not code.
        if let Some(s) = self.code.sec(a) {
            let word = |k: u32| self.code.u32_at(a + 4 * k).filter(|v| *v >= s.start && *v < s.end());
            if (0..3).all(|k| word(k).is_some()) {
                return false;
            }
        }
        let Some(p) = self.code.slice(a - 3, 3) else { return false };
        let after_end = matches!(p[2], 0xcc | 0x90 | 0xc3) || p[0] == 0xc2;
        let Some(bytes) = self.code.slice(a, 15) else { return false };
        let mut d = Decoder::with_ip(32, bytes, a as u64, DecoderOptions::NONE);
        let i = d.decode();
        after_end && !i.is_invalid()
    }

    /// The code at `a` is a SecuROM stub, not a function body: `push imm32; call rel32` (a first-call stub) or
    /// `push imm32` again (its VM entry).
    pub fn is_stub_at(&self, a: u32) -> bool {
        self.code.slice(a, 6).is_some_and(|b| b.len() == 6 && b[0] == 0x68 && (b[5] == 0xe8 || b[5] == 0x68))
    }

    /// What the instruction run at `a` ends in, decoding straight on (no branch followed) for up to 4096 bytes:
    /// `ret`, `jmp` (an unconditional or indirect jump), `invalid` (a byte run that does not decode) or `long`.
    pub fn linear_end(&self, a: u32) -> &'static str {
        let mut at = a;
        let mut instr = Instruction::default();
        while at < a.saturating_add(4096) {
            let Some(bytes) = self.code.slice(at, 15) else { return "invalid" };
            if bytes.is_empty() {
                return "invalid";
            }
            let mut d = Decoder::with_ip(32, bytes, at as u64, DecoderOptions::NONE);
            d.decode_out(&mut instr);
            if instr.is_invalid() {
                return "invalid";
            }
            match instr.flow_control() {
                FlowControl::Return => return "ret",
                FlowControl::UnconditionalBranch | FlowControl::IndirectBranch => return "jmp",
                _ => {}
            }
            at += instr.len() as u32;
        }
        "long"
    }

    /// (export `.text` function starts, how many of them satisfy [`Scan::looks_like_start`]).
    pub fn start_rule_recall(&self, starts: &BTreeSet<u32>) -> (usize, usize) {
        let t: Vec<u32> = starts.iter().copied().filter(|a| self.in_text(*a)).collect();
        (t.len(), t.iter().filter(|a| self.looks_like_start(**a)).count())
    }

    /// The `call`/`jmp rel32` byte patterns in `.text` that land on `a`: (site, the export function whose start
    /// is the last at or before the site, whether the decoder read an instruction there).
    pub fn rel_sites(&self, a: u32, starts: &BTreeSet<u32>) -> Vec<(u32, u32, bool)> {
        let mut out = Vec::new();
        let Some(s) = self.code.sec(self.text.0) else { return out };
        for k in 0..s.bytes.len().saturating_sub(4) {
            if s.bytes[k] != 0xe8 && s.bytes[k] != 0xe9 {
                continue;
            }
            let rel = u32::from_le_bytes([s.bytes[k + 1], s.bytes[k + 2], s.bytes[k + 3], s.bytes[k + 4]]);
            let site = s.start + k as u32;
            if site.wrapping_add(5).wrapping_add(rel) != a {
                continue;
            }
            let f = starts.range(..=site).next_back().copied().unwrap_or(0);
            let decoded = self.ops.get(&f).is_some_and(|o| o.calls.iter().chain(&o.jumps).chain(&o.strays).any(|e| e.0 == site));
            out.push((site, f, decoded));
        }
        out
    }

    /// Every reference to `a` in the bytes, for an address that is no function start of the export
    /// (a function start's are in [`Scan::refs`]).
    pub fn refs_to(&self, a: u32) -> Vec<Ref> {
        let mut out = Vec::new();
        for (&va, o) in &self.ops {
            for &(site, t) in &o.calls {
                if t == a {
                    out.push(Ref { kind: RefKind::Call, site, owner: va });
                }
            }
            for &(site, t) in o.jumps.iter().chain(&o.strays) {
                if t == a {
                    out.push(Ref { kind: RefKind::Jump, site, owner: va });
                }
            }
            for &(site, v) in &o.values {
                if v == a {
                    out.push(Ref { kind: RefKind::Operand, site, owner: va });
                }
            }
        }
        let needle = a.to_le_bytes();
        for s in &self.code.secs {
            for (k, w) in s.bytes.windows(4).enumerate() {
                if w == needle {
                    let site = s.start + k as u32;
                    let owner = self.data.object_of(&self.code, site).unwrap_or(site);
                    let kind = if !s.exec && k % 4 == 0 { RefKind::Dword } else { RefKind::Window };
                    out.push(Ref { kind, site, owner });
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(secs: &[(&str, u32, bool, Vec<u8>)]) -> CodeMap {
        CodeMap { secs: secs.iter().map(|(n, s, e, b)| Sec { name: n.to_string(), start: *s, exec: *e, bytes: b.clone() }).collect() }
    }

    fn le(v: u32) -> [u8; 4] {
        v.to_le_bytes()
    }

    #[test]
    fn a_call_a_tail_jump_and_an_address_operand_are_read_from_the_bytes() {
        // 0x401000: push 0x401100; call 0x401100(rel); jmp 0x401200(rel); ret never reached
        let mut t = vec![0u8; 0x300];
        let mut p = 0;
        t[p] = 0x68;
        t[p + 1..p + 5].copy_from_slice(&le(0x401100));
        p += 5;
        t[p] = 0xe8;
        t[p + 1..p + 5].copy_from_slice(&le(0x401100u32.wrapping_sub(0x401000 + p as u32 + 5)));
        p += 5;
        t[p] = 0xe9;
        t[p + 1..p + 5].copy_from_slice(&le(0x401200u32.wrapping_sub(0x401000 + p as u32 + 5)));
        t[0x100] = 0xc3;
        t[0x200] = 0xc3;
        let code = map(&[(".text", 0x401000, true, t)]);
        let starts: BTreeSet<u32> = [0x401000, 0x401100, 0x401200].into();
        let o = decode_function(&code, 0x401000, &|a| starts.contains(&a));
        assert_eq!(o.calls, vec![(0x401005, 0x401100)]);
        assert_eq!(o.jumps, vec![(0x40100a, 0x401200)]);
        assert_eq!(o.values, vec![(0x401000, 0x401100)]);
    }

    #[test]
    fn fall_through_into_another_function_adds_no_edge() {
        // 0x401000: call rel to 0x401020 then nops into 0x401010, a function start whose body calls 0x401050.
        let mut t = vec![0x90u8; 0x100];
        t[0] = 0xe8;
        t[1..5].copy_from_slice(&le(0x401020u32.wrapping_sub(0x401005)));
        t[0x10] = 0xe8;
        t[0x11..0x15].copy_from_slice(&le(0x401050u32.wrapping_sub(0x401015)));
        let code = map(&[(".text", 0x401000, true, t)]);
        let starts: BTreeSet<u32> = [0x401000, 0x401010, 0x401020, 0x401050].into();
        let o = decode_function(&code, 0x401000, &|a| starts.contains(&a));
        assert_eq!(o.calls, vec![(0x401000, 0x401020)]);
    }

    #[test]
    fn a_switch_table_reads_its_entries_as_branches_inside_the_function() {
        // cmp eax,1; ja end; jmp [eax*4+0x401080]; case0: call 0x401200; ret; case1: call 0x401300; ret
        let mut t = vec![0xccu8; 0x300];
        let code_bytes: Vec<u8> = vec![
            0x83, 0xf8, 0x01, // cmp eax,1
            0x77, 0x0e, // ja +14 -> 0x401011 (ret)
            0xff, 0x24, 0x85, 0x80, 0x10, 0x40, 0x00, // jmp [eax*4+0x401080]
        ];
        t[..code_bytes.len()].copy_from_slice(&code_bytes);
        // case 0 at 0x401020, case 1 at 0x401030, end ret at 0x401011
        t[0x13] = 0xc3;
        t[0x20] = 0xe8;
        t[0x21..0x25].copy_from_slice(&le(0x401200u32.wrapping_sub(0x401025)));
        t[0x25] = 0xc3;
        t[0x30] = 0xe8;
        t[0x31..0x35].copy_from_slice(&le(0x401300u32.wrapping_sub(0x401035)));
        t[0x35] = 0xc3;
        t[0x80..0x84].copy_from_slice(&le(0x401020));
        t[0x84..0x88].copy_from_slice(&le(0x401030));
        t[0x88..0x8c].copy_from_slice(&le(0x401040)); // past the count: not an entry
        let code = map(&[(".text", 0x401000, true, t)]);
        let starts: BTreeSet<u32> = [0x401000, 0x401200, 0x401300].into();
        let mut o = decode_function(&code, 0x401000, &|a| starts.contains(&a));
        o.calls.sort();
        assert_eq!(o.calls, vec![(0x401020, 0x401200), (0x401030, 0x401300)]);
        assert_eq!(o.switch_tables, 1);
    }

    #[test]
    fn an_object_runs_to_the_next_named_address_and_the_cap() {
        let code = map(&[(".rdata", 0x500000, false, vec![0u8; 0x200])]);
        let d = DataIndex::build(&code, [0x500010u32, 0x500080].into_iter(), std::iter::empty(), 0x40);
        assert_eq!(d.extent(&code, 0x500010), Some((0x500010, 0x500050)), "capped before the next name");
        let d = DataIndex::build(&code, [0x500010u32, 0x500030].into_iter(), std::iter::empty(), 0x1000);
        assert_eq!(d.extent(&code, 0x500010), Some((0x500010, 0x500030)), "ends at the next named address");
        assert_eq!(d.object_of(&code, 0x500020), Some(0x500010));
        assert_eq!(d.object_of(&code, 0x500030), Some(0x500030));
    }

    #[test]
    fn an_aligned_dword_into_data_names_that_object() {
        let mut b = vec![0u8; 0x100];
        b[0..4].copy_from_slice(&le(0x500040));
        let code = map(&[(".rdata", 0x500000, false, b)]);
        let d = DataIndex::build(&code, std::iter::empty(), std::iter::empty(), 0x1000);
        assert!(d.named.contains(&0x500040));
        assert_eq!(d.extent(&code, 0x500000), Some((0x500000, 0x500040)));
    }

    #[test]
    fn a_function_start_is_aligned_after_padding_or_a_ret_and_decodes() {
        let mut t = vec![0x90u8; 0x100];
        t[0x0f] = 0xc3; // ret, then 0x401010 starts
        t[0x2f] = 0xcc; // int3, then 0x401030
        t[0x4f] = 0x8b; // neither, then 0x401050
        t[0x6d] = 0xc2; // ret 4, then 0x401070
        t[0x6e] = 0x04;
        t[0x6f] = 0x00;
        t[0x8f] = 0xcc; // padding, then 0x401090 is not a valid instruction
        t[0x90] = 0x0f;
        t[0x91] = 0x04;
        let code = map(&[(".text", 0x401000, true, t)]);
        let sc = Scan { text: (0x401000, 0x401100), code, starts: [0x401000].into(), ..Scan::default() };
        assert!(sc.looks_like_start(0x401010));
        assert!(sc.looks_like_start(0x401030));
        assert!(!sc.looks_like_start(0x401050));
        assert!(sc.looks_like_start(0x401070));
        assert!(!sc.looks_like_start(0x401090));
        assert!(!sc.looks_like_start(0x401031), "not 16-aligned");
    }

    #[test]
    fn push_a_return_address_then_jmp_is_a_call_that_comes_back_and_push_then_ret_is_a_jump() {
        // 0x401000: push 0x401020; jmp 0x401200 (call 0x401200, back at 0x401020: call 0x401300; ret)
        // 0x401040: push 0x401400; ret (a jump to the function at 0x401400)
        let mut t = vec![0xccu8; 0x500];
        t[0] = 0x68;
        t[1..5].copy_from_slice(&le(0x401020));
        t[5] = 0xe9;
        t[6..10].copy_from_slice(&le(0x401200u32.wrapping_sub(0x40100a)));
        t[0x20] = 0xe8;
        t[0x21..0x25].copy_from_slice(&le(0x401300u32.wrapping_sub(0x401025)));
        t[0x25] = 0xc3;
        t[0x40] = 0x68;
        t[0x41..0x45].copy_from_slice(&le(0x401400));
        t[0x45] = 0xc3;
        let code = map(&[(".text", 0x401000, true, t)]);
        let starts: BTreeSet<u32> = [0x401000, 0x401040, 0x401200, 0x401300, 0x401400].into();
        let o = decode_function(&code, 0x401000, &|a| starts.contains(&a));
        assert!(o.calls.contains(&(0x401005, 0x401200)), "{:?}", o.calls);
        assert!(o.calls.contains(&(0x401020, 0x401300)), "the code at the return address is read");
        let p = decode_function(&code, 0x401040, &|a| starts.contains(&a));
        assert_eq!(p.jumps, vec![(0x401045, 0x401400)]);
        assert!(p.calls.is_empty());
    }

    #[test]
    fn push_a_return_address_then_push_a_target_then_ret_is_a_call_that_comes_back() {
        // 0x401000: push 0x401020; push 0x401200; ret (call 0x401200, back at 0x401020: call 0x401300; ret)
        let mut t = vec![0xccu8; 0x500];
        t[0] = 0x68;
        t[1..5].copy_from_slice(&le(0x401020));
        t[5] = 0x68;
        t[6..10].copy_from_slice(&le(0x401200));
        t[10] = 0xc3;
        t[0x20] = 0xe8;
        t[0x21..0x25].copy_from_slice(&le(0x401300u32.wrapping_sub(0x401025)));
        t[0x25] = 0xc3;
        let code = map(&[(".text", 0x401000, true, t)]);
        let starts: BTreeSet<u32> = [0x401000, 0x401200, 0x401300].into();
        let o = decode_function(&code, 0x401000, &|a| starts.contains(&a));
        assert_eq!(o.calls.iter().filter(|c| c.1 == 0x401200).count(), 1, "{:?}", o.calls);
        assert!(o.calls.contains(&(0x401020, 0x401300)), "the code at the return address is read");
        assert!(o.jumps.is_empty(), "{:?}", o.jumps);
    }

    #[test]
    fn a_byte_or_word_read_names_a_table_of_scalars_and_a_dword_read_names_pointers() {
        // 0x401000: movzx eax, word ptr [ebp*2 + 0x500000]; movzx ecx, byte ptr [ebp + 0x500010]; mov edx, [ebp*4 + 0x500020];
        // call dword ptr [0x500030]; ret
        let mut t = vec![0xccu8; 0x100];
        let code: Vec<u8> = vec![
            0x0f, 0xb7, 0x04, 0x6d, 0x00, 0x00, 0x50, 0x00, //
            0x0f, 0xb6, 0x8d, 0x10, 0x00, 0x50, 0x00, //
            0x8b, 0x14, 0xad, 0x20, 0x00, 0x50, 0x00, //
            0xff, 0x15, 0x30, 0x00, 0x50, 0x00, //
            0xc3,
        ];
        t[..code.len()].copy_from_slice(&code);
        let code = map(&[(".text", 0x401000, true, t), (".rdata", 0x500000, false, vec![0u8; 0x100])]);
        let o = decode_function(&code, 0x401000, &|_| false);
        assert_eq!(o.values.iter().map(|v| v.1).collect::<Vec<_>>(), vec![0x500020, 0x500030], "{:?}", o.values);
        assert_eq!(o.scalars.iter().map(|v| v.1).collect::<Vec<_>>(), vec![0x500000, 0x500010]);
    }

    #[test]
    fn a_listing_gives_the_operands_that_are_no_branch_targets() {
        let l = "-- block 0x02484c60\n  2484c60: push esi\n  2484c61: push 0x2484c77\n  2484c66: jmp 0x0074b760\n  2484c7c: jmp dword ptr [0xb05164]\n  2484c90: mov eax,[0x00d1aab0]\n  2484c94: mov eax,[esp+0x10]\n";
        let v = listing_operands(l, &|a| (0x400000..0x3200000).contains(&a));
        assert_eq!(v, vec![(0x2484c61, 0x2484c77), (0x2484c7c, 0xb05164), (0x2484c90, 0xd1aab0)]);
    }
}
