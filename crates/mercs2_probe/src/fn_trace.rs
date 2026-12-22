//! The tracer behind `fn-spec`: runs one exe function in Unicorn with every input marked, and reports what
//! it read before writing, what it dereferenced and at which offsets, what it wrote and how it returned.
//!
//! Inputs are *marked* by value. A register or stack word the run starts with holds the address of its own
//! region (`region_ptr`): 1 MiB windows at `ROOT_BASE`, one per input. A read or write inside a window is a
//! dereference of that input, so the access names the input and the offset. A dword read from a region for the
//! first time is filled on the spot with the address of a child region (`pattern` runs), so a pointer loaded
//! from a block is recognised the same way and its accesses name (parent, offset). Instructions are decoded as
//! they execute; a register read before any write — apart from a `push` that saves it and the `pop` that
//! restores it — is an input. Nothing here decodes the function's decompile.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use iced_x86::{Decoder, DecoderOptions, FlowControl, Instruction, InstructionInfoFactory, Mnemonic, OpAccess, OpKind, Register};
use unicorn_engine::{Arch, HookType, MemType, Mode, Prot, RegisterX86, Unicorn};

use crate::fn_emu::{MappedImage, Stop, RETURN_SENTINEL, STACK_TOP};

const PAGE: u64 = 0x1000;
const STACK_LO: u32 = 0x0F00_0000;
const STACK_SIZE: u32 = 0x0010_0000;
const STUB_BASE: u32 = 0x0D00_0000;
const STACK_WINDOW: u32 = 0x4000;
/// Bytes of stack above the return address that count as the function's arguments.
pub const STACK_ARG_BYTES: u32 = 64;
/// Memory accesses one run may make before it counts as out of instructions.
const MAX_MEM_OPS: u64 = 400_000;

pub const CHILD_BASE: u32 = 0x2000_0000;
pub const CHILD_STRIDE: u32 = 0x4000;
pub const CHILD_PAD: u32 = 0x1000;
pub const MAX_CHILD: u32 = 4096;
pub const ROOT_BASE: u32 = 0x6000_0000;
pub const ROOT_STRIDE: u32 = 0x0010_0000;
pub const ROOT_PAD: u32 = 0x8000;
pub const ROOTS: u32 = 32;
/// Region keys below this are inputs (registers 0..7, then stack words); from it up, child `rk - FIRST_CHILD`.
pub const FIRST_CHILD: u32 = ROOTS;
/// Root key of stack argument word `k`.
pub const STACK_ROOT0: u32 = 7;
pub const STACK_WORDS: usize = 16;

/// The general registers, in `fn_emu::Reg` order.
pub const GPR: [Register; 7] = [Register::EAX, Register::ECX, Register::EDX, Register::EBX, Register::ESI, Register::EDI, Register::EBP];
pub const GPR_NAMES: [&str; 7] = ["eax", "ecx", "edx", "ebx", "esi", "edi", "ebp"];

/// How an access uses its bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Cls {
    Int,
    F32,
    F64,
    F80,
    /// Packed single, packed double, other vector.
    P32,
    P64,
    Vec,
}

/// The address a pointer to region `rk` holds.
pub fn region_ptr(rk: u32) -> u32 {
    if rk < FIRST_CHILD {
        ROOT_BASE + rk * ROOT_STRIDE + ROOT_PAD
    } else {
        CHILD_BASE + (rk - FIRST_CHILD) * CHILD_STRIDE + CHILD_PAD
    }
}

/// The region an address is in and its offset from the region's pointer.
pub fn decode_region(a: u32) -> Option<(u32, i64)> {
    if (ROOT_BASE..ROOT_BASE + ROOTS * ROOT_STRIDE).contains(&a) {
        let r = (a - ROOT_BASE) / ROOT_STRIDE;
        return Some((r, ((a - ROOT_BASE) % ROOT_STRIDE) as i64 - ROOT_PAD as i64));
    }
    if (CHILD_BASE..CHILD_BASE + MAX_CHILD * CHILD_STRIDE).contains(&a) {
        let c = (a - CHILD_BASE) / CHILD_STRIDE;
        return Some((FIRST_CHILD + c, ((a - CHILD_BASE) % CHILD_STRIDE) as i64 - CHILD_PAD as i64));
    }
    None
}

#[derive(Clone, Debug)]
pub struct RAcc {
    pub rk: u32,
    pub off: i64,
    pub size: u8,
    pub write: bool,
    pub cls: Cls,
}

#[derive(Clone, Debug)]
pub struct SAcc {
    pub off: u32,
    pub size: u8,
    pub cls: Cls,
}

#[derive(Clone, Debug)]
pub struct GAcc {
    pub addr: u32,
    pub size: u8,
    pub write: bool,
    pub cls: Cls,
}

/// What a run starts with.
#[derive(Clone)]
pub struct Input {
    pub regs: [u32; 7],
    pub stack: [u32; STACK_WORDS],
    pub xmm: [[u8; 16]; 8],
    pub pattern: bool,
    pub max_steps: u64,
    pub control_word: u16,
    /// Bytes placed in a region before the run: `(region, offset from its pointer, bytes)`.
    pub fields: Vec<(u32, u32, Vec<u8>)>,
    /// Bytes placed in the image before the run (undone after it).
    pub pokes: Vec<(u32, Vec<u8>)>,
}

/// What a run did.
pub struct Report {
    pub stop: Stop,
    pub reg_in: [Option<u32>; 7],
    pub xmm_in: [Option<(u32, Cls)>; 8],
    pub stack: Vec<SAcc>,
    pub racc: Vec<RAcc>,
    pub gacc: Vec<GAcc>,
    pub fs: Vec<u32>,
    pub unmodeled: BTreeSet<String>,
    pub defined: [bool; 7],
    pub xdef: [bool; 8],
    pub xcls: [Option<Cls>; 8],
    pub x87_in: i32,
    pub x87_end: i32,
    pub esp: u32,
    pub exhausted: bool,
}

/// A function's instructions found by following its control flow.
#[derive(Clone)]
pub struct Body {
    pub va: u32,
    pub size: u32,
    pub insns: BTreeMap<u32, Instruction>,
}

/// Bytes of the mapped image at `va`, up to `n`, from the one run that holds `va`.
pub fn image_bytes(image: &MappedImage, va: u32, n: usize) -> Option<Vec<u8>> {
    for (base, bytes) in &image.runs {
        if va >= *base && ((va - *base) as usize) < bytes.len() {
            let o = (va - *base) as usize;
            return Some(bytes[o..(o + n).min(bytes.len())].to_vec());
        }
    }
    None
}

pub fn decode_at(image: &MappedImage, at: u32) -> Option<Instruction> {
    let bytes = image_bytes(image, at, 15)?;
    let mut d = Decoder::with_ip(32, &bytes, at as u64, DecoderOptions::NONE);
    let i = d.decode();
    if i.is_invalid() {
        None
    } else {
        Some(i)
    }
}

impl Body {
    /// Decode by following branches from `va`. `size` bounds the function when known; without it the walk
    /// is bounded by 0x4000 bytes and the size is the end of the last instruction reached.
    pub fn decode(image: &MappedImage, va: u32, size: Option<u32>) -> Result<Body, String> {
        let limit = va.saturating_add(size.unwrap_or(0x4000));
        let mut insns: BTreeMap<u32, Instruction> = BTreeMap::new();
        let mut work = vec![va];
        while let Some(mut a) = work.pop() {
            loop {
                if a < va || a >= limit || insns.contains_key(&a) {
                    break;
                }
                let Some(i) = decode_at(image, a) else { break };
                let next = a + i.len() as u32;
                insns.insert(a, i);
                match i.flow_control() {
                    FlowControl::Next | FlowControl::Call | FlowControl::IndirectCall | FlowControl::Interrupt => {
                        if i.mnemonic() == Mnemonic::Int3 {
                            break;
                        }
                        a = next;
                    }
                    FlowControl::ConditionalBranch => {
                        work.push(i.near_branch_target() as u32);
                        a = next;
                    }
                    FlowControl::UnconditionalBranch => {
                        work.push(i.near_branch_target() as u32);
                        break;
                    }
                    FlowControl::IndirectBranch => {
                        if i.memory_base() == Register::None && i.memory_index() != Register::None && i.memory_index_scale() == 4 {
                            let table = i.memory_displacement64() as u32;
                            for k in 0..256u32 {
                                let Some(b) = image_bytes(image, table + 4 * k, 4) else { break };
                                if b.len() < 4 {
                                    break;
                                }
                                let t = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                                if t < va || t >= limit {
                                    break;
                                }
                                work.push(t);
                            }
                        }
                        break;
                    }
                    _ => break,
                }
            }
        }
        if insns.is_empty() {
            return Err(format!("no instruction decodes at 0x{va:08X}"));
        }
        let size = size.unwrap_or_else(|| insns.iter().map(|(a, i)| a + i.len() as u32).max().unwrap_or(va) - va);
        Ok(Body { va, size, insns })
    }

    pub fn end(&self) -> u32 {
        self.va + self.size
    }
}

fn is_xmm_or_st(i: &Instruction, k: u32) -> bool {
    i.op_kind(k) == OpKind::Register && i.op_register(k).is_xmm()
}

/// How the instruction's memory (or source) operand is used.
pub fn class_of(i: &Instruction) -> Cls {
    let name = format!("{:?}", i.mnemonic()).to_ascii_lowercase();
    if name.starts_with("cvt") {
        let rest = name.strip_prefix("cvtt").or_else(|| name.strip_prefix("cvt")).unwrap_or("");
        return match rest.get(..2) {
            Some("ss") => Cls::F32,
            Some("sd") => Cls::F64,
            Some("ps") => Cls::P32,
            Some("pd") => Cls::P64,
            Some("si") => Cls::Int,
            _ => Cls::Vec,
        };
    }
    if name.starts_with('f') {
        let mem = i.memory_size().size();
        return if name.starts_with("fi") && name != "fincstp" {
            Cls::Int
        } else {
            match mem {
                4 => Cls::F32,
                8 => Cls::F64,
                10 => Cls::F80,
                _ => Cls::F80,
            }
        };
    }
    if (0..i.op_count()).any(|k| is_xmm_or_st(i, k)) {
        if name == "movd" || name == "movq" {
            return Cls::Int;
        }
        return if name.ends_with("ss") {
            Cls::F32
        } else if name.ends_with("sd") {
            Cls::F64
        } else if name.ends_with("ps") {
            Cls::P32
        } else if name.ends_with("pd") {
            Cls::P64
        } else {
            Cls::Vec
        };
    }
    Cls::Int
}

/// The class an xmm destination is left holding.
fn dest_class(i: &Instruction) -> Cls {
    let name = format!("{:?}", i.mnemonic()).to_ascii_lowercase();
    if let Some(rest) = name.strip_prefix("cvtt").or_else(|| name.strip_prefix("cvt")) {
        return match rest.get(3..5) {
            Some("ss") => Cls::F32,
            Some("sd") => Cls::F64,
            Some("ps") => Cls::P32,
            Some("pd") => Cls::P64,
            _ => Cls::Vec,
        };
    }
    class_of(i)
}

enum X87 {
    No,
    Eff(i32, i32),
    Reset,
    Unmodeled(String),
}

fn x87_of(i: &Instruction) -> X87 {
    use Mnemonic::*;
    let m = i.mnemonic();
    let name = format!("{m:?}");
    if !name.starts_with('F') || matches!(m, Fxsave | Fxrstor | Fxsave64 | Fxrstor64) {
        return if matches!(m, Fxsave | Fxrstor | Fxsave64 | Fxrstor64) { X87::Unmodeled(name) } else { X87::No };
    }
    let sti = (0..i.op_count())
        .filter(|&k| i.op_kind(k) == OpKind::Register)
        .map(|k| i.op_register(k))
        .filter(|r| r.is_st())
        .map(|r| r.number() as i32 + 1)
        .max()
        .unwrap_or(0);
    let e = |need: i32, delta: i32| X87::Eff(need.max(sti), delta);
    match m {
        Fld | Fld1 | Fldz | Fldpi | Fldl2e | Fldl2t | Fldlg2 | Fldln2 | Fild | Fbld => e(0, 1),
        Fst | Fist => e(1, 0),
        Fstp | Fistp | Fisttp | Fbstp => e(1, -1),
        Fadd | Fsub | Fsubr | Fmul | Fdiv | Fdivr | Fiadd | Fisub | Fisubr | Fimul | Fidiv | Fidivr => e(1, 0),
        Faddp | Fsubp | Fsubrp | Fmulp | Fdivp | Fdivrp => e(2, -1),
        Fcom | Fucom | Ficom | Fcomi | Fucomi => e(1, 0),
        Fcomp | Fucomp | Ficomp | Fcomip | Fucomip => e(1, -1),
        Fcompp | Fucompp => e(2, -2),
        Fchs | Fabs | Fsqrt | Fsin | Fcos | Frndint | F2xm1 | Fxam | Ftst => e(1, 0),
        Fsincos | Fptan | Fxtract => e(1, 1),
        Fpatan | Fyl2x | Fyl2xp1 => e(2, -1),
        Fscale | Fprem | Fprem1 => e(2, 0),
        Fxch => e(1, 0),
        Fcmovb | Fcmove | Fcmovbe | Fcmovu | Fcmovnb | Fcmovne | Fcmovnbe | Fcmovnu => e(1, 0),
        Fnstcw | Fstcw | Fldcw | Fnstsw | Fstsw | Wait | Fnclex | Fclex | Fnop | Ffree => e(0, 0),
        Fninit | Finit => X87::Reset,
        _ => X87::Unmodeled(name),
    }
}

fn gpr_index(r: Register) -> Option<usize> {
    match r.full_register32() {
        Register::EAX => Some(0),
        Register::ECX => Some(1),
        Register::EDX => Some(2),
        Register::EBX => Some(3),
        Register::ESI => Some(4),
        Register::EDI => Some(5),
        Register::EBP => Some(6),
        _ => None,
    }
}

fn is_zero_idiom(i: &Instruction) -> bool {
    use Mnemonic::*;
    matches!(i.mnemonic(), Xor | Sub | Sbb | Pxor | Xorps | Xorpd | Pcmpeqb | Pcmpeqw | Pcmpeqd)
        && i.op_count() == 2
        && i.op0_kind() == OpKind::Register
        && i.op1_kind() == OpKind::Register
        && i.op0_register() == i.op1_register()
}

/// A scalar SSE instruction whose destination keeps its upper lanes, so iced calls it a read-write of the destination.
fn writes_low_lane_only(m: Mnemonic) -> bool {
    use Mnemonic::*;
    matches!(m, Movss | Movsd | Cvtsi2ss | Cvtsi2sd | Cvtss2sd | Cvtsd2ss | Sqrtss | Sqrtsd | Rcpss | Rsqrtss | Roundss | Roundsd | Movd | Movq)
}

struct Ts {
    fn_lo: u32,
    fn_hi: u32,
    image_lo: u32,
    image_hi: u32,
    writable: Vec<(u32, u32)>,
    imports: Vec<(u32, String)>,
    max_steps: u64,
    pattern: bool,
    stop: Option<Stop>,
    steps: u64,
    mem_ops: u64,
    defined: [bool; 7],
    xdef: [bool; 8],
    xcls: [Option<Cls>; 8],
    reg_in: [Option<u32>; 7],
    xmm_in: [Option<(u32, Cls)>; 8],
    saved: BTreeMap<u32, usize>,
    stack_written: BTreeSet<u32>,
    stack: Vec<SAcc>,
    racc: Vec<RAcc>,
    gacc: Vec<GAcc>,
    fs: Vec<u32>,
    unmodeled: BTreeSet<String>,
    x87_in: i32,
    x87_cur: i32,
    cur_cls: Cls,
    cur_is_pop: bool,
    cur_is_push: bool,
    inited: BTreeSet<u32>,
    touched: BTreeSet<u32>,
    dirty: BTreeMap<u64, Vec<u8>>,
    tree: BTreeMap<(u32, u32), u32>,
    next_child: u32,
    exhausted: bool,
    icache: HashMap<u32, Instruction>,
    factory: InstructionInfoFactory,
    /// Calls the discovery runs through without running them (a service's answer is given on the real machine): address to name.
    stubs: HashMap<u32, String>,
    through: BTreeSet<String>,
}

impl Ts {
    fn read_reg(&mut self, r: Register, ip: u32, cls: Cls) {
        if let Some(i) = gpr_index(r) {
            if !self.defined[i] && self.reg_in[i].is_none() {
                self.reg_in[i] = Some(ip);
            }
        } else if r.is_xmm() {
            let n = r.number();
            if !self.xdef[n] && self.xmm_in[n].is_none() {
                self.xmm_in[n] = Some((ip, cls));
            }
        }
    }

    fn write_reg(&mut self, r: Register, cls: Cls) {
        if let Some(i) = gpr_index(r) {
            self.defined[i] = true;
        } else if r.is_xmm() {
            let n = r.number();
            self.xdef[n] = true;
            self.xcls[n] = Some(cls);
        }
    }

    fn process(&mut self, ip: u32, insn: &Instruction, esp: u32) {
        self.steps += 1;
        let cls = class_of(insn);
        self.cur_cls = cls;
        self.cur_is_pop = matches!(insn.mnemonic(), Mnemonic::Pop | Mnemonic::Leave);
        self.cur_is_push = insn.mnemonic() == Mnemonic::Push;
        if insn.segment_prefix() == Register::FS {
            self.fs.push(ip);
        }
        match x87_of(insn) {
            X87::No => {}
            X87::Eff(need, delta) => {
                if self.x87_cur < need {
                    self.x87_in += need - self.x87_cur;
                    self.x87_cur = need;
                }
                self.x87_cur += delta;
            }
            X87::Reset => self.x87_cur = 0,
            X87::Unmodeled(n) => {
                self.unmodeled.insert(n);
            }
        }
        if (0..insn.op_count()).any(|k| insn.op_kind(k) == OpKind::Register && insn.op_register(k).is_mm()) {
            self.unmodeled.insert("MMX register".to_string());
        }
        // a push of a register no write has touched saves its entry value; the pop that restores it is no read
        if insn.mnemonic() == Mnemonic::Push && insn.op0_kind() == OpKind::Register {
            if let Some(i) = gpr_index(insn.op0_register()) {
                if !self.defined[i] {
                    self.saved.insert(esp.wrapping_sub(4), i);
                }
                return;
            }
        }
        if insn.mnemonic() == Mnemonic::Pop && insn.op0_kind() == OpKind::Register {
            if let Some(i) = gpr_index(insn.op0_register()) {
                match self.saved.remove(&esp) {
                    Some(j) if j == i => self.defined[i] = false,
                    Some(j) => {
                        if self.reg_in[j].is_none() {
                            self.reg_in[j] = Some(ip);
                        }
                        self.defined[i] = true;
                    }
                    None => self.defined[i] = true,
                }
                return;
            }
        }
        let zero = is_zero_idiom(insn);
        let low_only = writes_low_lane_only(insn.mnemonic());
        let used: Vec<(Register, OpAccess)> = self.factory.info(insn).used_registers().iter().map(|u| (u.register(), u.access())).collect();
        let dest = dest_class(insn);
        for (r, acc) in &used {
            let reads = matches!(acc, OpAccess::Read | OpAccess::ReadWrite | OpAccess::CondRead | OpAccess::ReadCondWrite);
            if !reads {
                continue;
            }
            if zero && Some(*r) == Some(insn.op0_register()) {
                continue;
            }
            if low_only && *acc == OpAccess::ReadWrite && insn.op0_kind() == OpKind::Register && *r == insn.op0_register() && r.is_xmm() {
                continue;
            }
            self.read_reg(*r, ip, cls);
        }
        for (r, acc) in &used {
            if matches!(acc, OpAccess::Write | OpAccess::ReadWrite) {
                self.write_reg(*r, dest);
            }
        }
    }
}

fn fail(what: &'static str) -> impl Fn(unicorn_engine::uc_error) -> String {
    move |e| format!("{what}: {e:?}")
}

fn insn_text(uc: &Unicorn<Ts>, eip: u64) -> String {
    use iced_x86::{Formatter, IntelFormatter};
    let mut bytes = [0u8; 16];
    for n in (1..=16).rev() {
        if let Ok(b) = uc.mem_read_as_vec(eip, n) {
            bytes[..n].copy_from_slice(&b);
            break;
        }
    }
    let mut decoder = Decoder::with_ip(32, &bytes, eip, DecoderOptions::NONE);
    let insn = decoder.decode();
    let mut text = String::new();
    IntelFormatter::new().format(&insn, &mut text);
    text
}

fn on_insn(uc: &mut Unicorn<Ts>, address: u64, size: u32) {
    let ip = address as u32;
    let esp = uc.reg_read(RegisterX86::ESP).unwrap_or(0) as u32;
    let cached = uc.get_data().icache.get(&ip).copied();
    let insn = match cached {
        Some(i) => i,
        None => {
            let bytes = uc.mem_read_as_vec(address, size.max(1) as usize).unwrap_or_default();
            let mut d = Decoder::with_ip(32, &bytes, address, DecoderOptions::NONE);
            let i = d.decode();
            uc.get_data_mut().icache.insert(ip, i);
            i
        }
    };
    let st = uc.get_data_mut();
    if let Some(name) = st.stubs.get(&ip).cloned() {
        st.through.insert(name);
    }
    st.process(ip, &insn, esp);
    if st.steps > st.max_steps && st.stop.is_none() {
        st.stop = Some(Stop::Limit);
        let _ = uc.emu_stop();
    }
}

fn mark_pages(st: &mut Ts, a: u32, size: usize) {
    let first = a & !0xFFF;
    let last = (a.wrapping_add(size as u32).wrapping_sub(1)) & !0xFFF;
    let mut p = first;
    while p <= last {
        st.touched.insert(p);
        p += 0x1000;
    }
}

fn on_mem(uc: &mut Unicorn<Ts>, kind: MemType, address: u64, size: usize, _value: i64) -> bool {
    let write = kind == MemType::WRITE;
    let a = address as u32;
    let end = a.wrapping_add(size as u32);
    let st = uc.get_data_mut();
    if st.stop.is_some() {
        return true;
    }
    // a `rep movs` runs its whole count inside one instruction: bound it by the accesses it makes
    st.mem_ops += 1;
    if st.mem_ops > MAX_MEM_OPS {
        st.stop = Some(Stop::Limit);
        let _ = uc.emu_stop();
        return true;
    }
    let st = uc.get_data_mut();
    // the function's own arguments
    if (STACK_TOP + 4..STACK_TOP + 4 + STACK_ARG_BYTES).contains(&a) {
        if write {
            for b in a..end {
                st.stack_written.insert(b);
            }
        } else if (a..end).any(|b| !st.stack_written.contains(&b)) {
            let cls = st.cur_cls;
            st.stack.push(SAcc { off: a - (STACK_TOP + 4), size: size as u8, cls });
        }
        return true;
    }
    if (STACK_LO..STACK_TOP + 4).contains(&a) {
        if write && !st.cur_is_push {
            st.saved.remove(&(a & !3));
        }
        if !write && !st.cur_is_pop {
            if let Some(j) = st.saved.remove(&(a & !3)) {
                if st.reg_in[j].is_none() {
                    st.reg_in[j] = Some(0);
                }
            }
        }
        return true;
    }
    if let Some((rk, off)) = decode_region(a) {
        mark_pages(st, a, size);
        let cls = st.cur_cls;
        let mut fills: Vec<(u32, u32)> = Vec::new();
        let first = a & !3;
        let mut d = first;
        while d < end {
            if st.inited.insert(d) && !write && st.pattern && size == 4 && a.is_multiple_of(4) && (0..0x1000).contains(&off) {
                let doff = (d as i64 - (a as i64 - off)) as u32;
                let key = (rk, doff);
                let child = match st.tree.get(&key) {
                    Some(c) => Some(*c),
                    None if st.next_child < MAX_CHILD => {
                        let c = FIRST_CHILD + st.next_child;
                        st.next_child += 1;
                        st.tree.insert(key, c);
                        Some(c)
                    }
                    None => {
                        st.exhausted = true;
                        None
                    }
                };
                if let Some(c) = child {
                    fills.push((d, region_ptr(c)));
                }
            }
            d += 4;
        }
        st.racc.push(RAcc { rk, off, size: size as u8, write, cls });
        for (d, v) in fills {
            let _ = uc.mem_write(d as u64, &v.to_le_bytes());
            mark_pages(uc.get_data_mut(), d, 4);
        }
        return true;
    }
    if a >= st.image_lo && a < st.image_hi {
        if write {
            let first = address & !(PAGE - 1);
            let last = (address + size as u64 - 1) & !(PAGE - 1);
            let mut page = first;
            while page <= last {
                if !uc.get_data().dirty.contains_key(&page) {
                    if let Ok(original) = uc.mem_read_as_vec(page, PAGE as usize) {
                        uc.get_data_mut().dirty.insert(page, original);
                    }
                }
                page += PAGE;
            }
        }
        let st = uc.get_data_mut();
        let in_fn = a >= st.fn_lo && a < st.fn_hi;
        if !in_fn && st.writable.iter().any(|(lo, hi)| a >= *lo && a < *hi) {
            let cls = st.cur_cls;
            st.gacc.push(GAcc { addr: a, size: size as u8, write, cls });
        }
    }
    true
}

/// One machine for every run of a function (and of the next one: the image is restored after each run).
pub struct Tracer {
    emu: Unicorn<'static, Ts>,
    /// What the current stubs overwrote, and the pages they mapped, to put back when the stubs change.
    stub_undo: Vec<(u64, Vec<u8>)>,
    stub_pages: Vec<u64>,
    scratch: bool,
}

/// Where a stub that answers with a pointer points: a zeroed block no input is marked on.
pub const DISCOVERY_SCRATCH: u32 = 0x0C00_0000;
const DISCOVERY_SCRATCH_SIZE: u64 = 0x1_0000;

impl Tracer {
    /// `writable`: the image ranges that are data a function can have as inputs (`.data`, `.bss`).
    pub fn new(image: &MappedImage, writable: Vec<(u32, u32)>) -> Result<Tracer, String> {
        let (begin, end) = (image.begin(), image.end());
        let state = Ts {
            fn_lo: 0,
            fn_hi: 0,
            image_lo: begin,
            image_hi: end,
            writable,
            imports: image.imports.clone(),
            max_steps: 0,
            pattern: false,
            stop: None,
            steps: 0,
            mem_ops: 0,
            defined: [false; 7],
            xdef: [false; 8],
            xcls: [None; 8],
            reg_in: [None; 7],
            xmm_in: [None; 8],
            saved: BTreeMap::new(),
            stack_written: BTreeSet::new(),
            stack: Vec::new(),
            racc: Vec::new(),
            gacc: Vec::new(),
            fs: Vec::new(),
            unmodeled: BTreeSet::new(),
            x87_in: 0,
            x87_cur: 0,
            cur_cls: Cls::Int,
            cur_is_pop: false,
            cur_is_push: false,
            inited: BTreeSet::new(),
            touched: BTreeSet::new(),
            dirty: BTreeMap::new(),
            tree: BTreeMap::new(),
            next_child: 0,
            exhausted: false,
            icache: HashMap::new(),
            factory: InstructionInfoFactory::new(),
            stubs: HashMap::new(),
            through: BTreeSet::new(),
        };
        let mut emu = Unicorn::new_with_data(Arch::X86, Mode::MODE_32, state).map_err(fail("unicorn"))?;
        for (va, bytes) in &image.runs {
            let size = (bytes.len() as u64).next_multiple_of(PAGE);
            emu.mem_map(*va as u64, size, Prot::ALL).map_err(fail("map the image"))?;
            emu.mem_write(*va as u64, bytes).map_err(fail("load the image"))?;
        }
        emu.mem_map(STACK_LO as u64, STACK_SIZE as u64, Prot::ALL).map_err(fail("map the stack"))?;
        emu.mem_map(STUB_BASE as u64, PAGE, Prot::ALL).map_err(fail("map the reset stub"))?;
        emu.mem_write(STUB_BASE as u64, &[0xDB, 0xE3, 0xFC]).map_err(fail("write the reset stub"))?;
        emu.mem_map(CHILD_BASE as u64, (MAX_CHILD * CHILD_STRIDE) as u64, Prot::ALL).map_err(fail("map the child regions"))?;
        emu.mem_map(ROOT_BASE as u64, (ROOTS * ROOT_STRIDE) as u64, Prot::ALL).map_err(fail("map the root regions"))?;
        emu.add_mem_hook(HookType::MEM_UNMAPPED, 1, 0, |uc, kind, address, size, _| {
            let eip = uc.reg_read(RegisterX86::EIP).unwrap_or(0);
            if uc.get_data().stop.is_some() {
                return false;
            }
            let stop = if kind == MemType::FETCH_UNMAPPED {
                if address == RETURN_SENTINEL as u64 {
                    Stop::Returned
                } else {
                    let target = address as u32;
                    let import = uc.get_data().imports.iter().find(|(v, _)| *v == target).map(|(_, n)| n.clone());
                    Stop::Left { target, import, from: eip as u32 }
                }
            } else {
                let what = if kind == MemType::WRITE_UNMAPPED { "write" } else { "read" };
                Stop::Fault(format!("{what} {size}B unmapped 0x{address:08X} at 0x{eip:08X}: {}", insn_text(uc, eip)))
            };
            uc.get_data_mut().stop = Some(stop);
            false
        })
        .map_err(fail("hook unmapped memory"))?;
        emu.add_code_hook(1, 0, on_insn).map_err(fail("hook instructions"))?;
        emu.add_mem_hook(HookType::MEM_READ | HookType::MEM_WRITE, 1, 0, on_mem).map_err(fail("hook memory"))?;
        Ok(Tracer { emu, stub_undo: Vec::new(), stub_pages: Vec::new(), scratch: false })
    }

    /// Run the calls of a spec's services as `ret`s from now on (see [`crate::fn_services::discovery_stubs`]): `(address, code, name)`.
    /// A run that reaches one says so in its report's `unmodeled` lines.
    pub fn set_stubs(&mut self, stubs: &[(u32, Vec<u8>, String)]) -> Result<(), String> {
        for (at, original) in std::mem::take(&mut self.stub_undo).into_iter().rev() {
            let _ = self.emu.mem_write(at, &original);
        }
        for page in std::mem::take(&mut self.stub_pages) {
            let _ = self.emu.mem_unmap(page, PAGE);
        }
        if !self.scratch {
            self.emu.mem_map(DISCOVERY_SCRATCH as u64, DISCOVERY_SCRATCH_SIZE, Prot::ALL).map_err(fail("map the scratch block"))?;
            self.scratch = true;
        }
        let st = self.emu.get_data_mut();
        st.stubs.clear();
        for (va, code, name) in stubs {
            let (first, last) = (*va as u64 & !(PAGE - 1), (*va as u64 + code.len() as u64 - 1) & !(PAGE - 1));
            let mut page = first;
            while page <= last {
                let mapped = self.emu.mem_regions().map(|rs| rs.iter().any(|r| page >= r.begin && page <= r.end)).unwrap_or(false);
                if !mapped {
                    self.emu.mem_map(page, PAGE, Prot::ALL).map_err(fail("map a stub page"))?;
                    self.emu.mem_write(page, &vec![0xCCu8; PAGE as usize]).map_err(fail("fill a stub page"))?;
                    self.stub_pages.push(page);
                }
                page += PAGE;
            }
            let original = self.emu.mem_read_as_vec(*va as u64, code.len()).map_err(fail("read before a stub"))?;
            self.stub_undo.push((*va as u64, original));
            self.emu.mem_write(*va as u64, code).map_err(fail("write a stub"))?;
            self.emu.get_data_mut().stubs.insert(*va, name.clone());
        }
        Ok(())
    }

    /// Forget the child regions of the previous function.
    pub fn reset_tree(&mut self) {
        let st = self.emu.get_data_mut();
        st.tree.clear();
        st.next_child = 0;
    }

    /// The child regions found so far: `(parent region, offset)` to child region key.
    pub fn tree(&self) -> BTreeMap<(u32, u32), u32> {
        self.emu.get_data().tree.clone()
    }

    pub fn run(&mut self, entry: u32, fn_range: (u32, u32), input: &Input) -> Result<Report, String> {
        {
            let st = self.emu.get_data_mut();
            st.fn_lo = fn_range.0;
            st.fn_hi = fn_range.1;
            st.max_steps = input.max_steps;
            st.pattern = input.pattern;
            st.stop = None;
            st.steps = 0;
            st.mem_ops = 0;
            st.defined = [false; 7];
            st.xdef = [false; 8];
            st.xcls = [None; 8];
            st.reg_in = [None; 7];
            st.xmm_in = [None; 8];
            st.saved.clear();
            st.stack_written.clear();
            st.stack.clear();
            st.racc.clear();
            st.gacc.clear();
            st.fs.clear();
            st.unmodeled.clear();
            st.through.clear();
            st.x87_in = 0;
            st.x87_cur = 0;
            st.inited.clear();
            st.touched.clear();
            st.exhausted = false;
        }
        let emu = &mut self.emu;
        emu.reg_write(RegisterX86::ESP, STACK_TOP as u64).map_err(fail("set esp"))?;
        emu.emu_start(STUB_BASE as u64, STUB_BASE as u64 + 3, 0, 10).map_err(fail("reset the FPU"))?;
        emu.reg_write(RegisterX86::FPCW, input.control_word as u64).map_err(fail("set the control word"))?;
        emu.reg_write(RegisterX86::EFLAGS, 0x202).map_err(fail("set eflags"))?;
        emu.reg_write(RegisterX86::MXCSR, 0x1F80).map_err(fail("set mxcsr"))?;
        let xmm = [RegisterX86::XMM0, RegisterX86::XMM1, RegisterX86::XMM2, RegisterX86::XMM3, RegisterX86::XMM4, RegisterX86::XMM5, RegisterX86::XMM6, RegisterX86::XMM7];
        for (n, r) in xmm.iter().enumerate() {
            emu.reg_write_long(*r, &input.xmm[n]).map_err(fail("set an xmm register"))?;
        }
        let regs = [RegisterX86::EAX, RegisterX86::ECX, RegisterX86::EDX, RegisterX86::EBX, RegisterX86::ESI, RegisterX86::EDI, RegisterX86::EBP];
        for (n, r) in regs.iter().enumerate() {
            emu.reg_write(*r, input.regs[n] as u64).map_err(fail("set a register"))?;
        }
        emu.mem_write((STACK_TOP - STACK_WINDOW) as u64, &vec![0u8; (STACK_WINDOW + 0x1000) as usize]).map_err(fail("clear the stack"))?;
        let mut frame = RETURN_SENTINEL.to_le_bytes().to_vec();
        for w in input.stack {
            frame.extend_from_slice(&w.to_le_bytes());
        }
        emu.mem_write(STACK_TOP as u64, &frame).map_err(fail("write the stack"))?;
        for (rk, off, bytes) in &input.fields {
            let at = region_ptr(*rk).wrapping_add(*off);
            emu.mem_write(at as u64, bytes).map_err(fail("write a region field"))?;
            let st = emu.get_data_mut();
            let mut d = at & !3;
            while d < at + bytes.len() as u32 {
                st.inited.insert(d);
                d += 4;
            }
            mark_pages(st, at, bytes.len());
        }
        for (addr, bytes) in &input.pokes {
            let first = *addr as u64 & !(PAGE - 1);
            let last = (*addr as u64 + bytes.len() as u64 - 1) & !(PAGE - 1);
            let mut page = first;
            while page <= last {
                if !emu.get_data().dirty.contains_key(&page) {
                    let original = emu.mem_read_as_vec(page, PAGE as usize).map_err(fail("read before a poke"))?;
                    emu.get_data_mut().dirty.insert(page, original);
                }
                page += PAGE;
            }
            emu.mem_write(*addr as u64, bytes).map_err(fail("poke"))?;
        }
        let started = emu.emu_start(entry as u64, RETURN_SENTINEL as u64, 0, (input.max_steps as usize).saturating_add(64));
        let eip = emu.reg_read(RegisterX86::EIP).unwrap_or(0);
        let stop = match (emu.get_data_mut().stop.take(), started) {
            (Some(s), _) => s,
            (None, Ok(())) if eip == RETURN_SENTINEL as u64 => Stop::Returned,
            (None, Ok(())) => Stop::Limit,
            (None, Err(e)) => Stop::Fault(format!("{e:?} at 0x{eip:08X}: {}", insn_text(emu, eip))),
        };
        let esp = emu.reg_read(RegisterX86::ESP).unwrap_or(0) as u32;
        let st = emu.get_data_mut();
        let through: Vec<String> = std::mem::take(&mut st.through).into_iter().collect();
        for name in through {
            st.unmodeled.insert(format!("discovery went through {name} without running it: it answered 0 (or a pointer to a scratch block); the rows are run on the machine with the spec's services"));
        }
        let report = Report {
            stop,
            reg_in: st.reg_in,
            xmm_in: st.xmm_in,
            stack: std::mem::take(&mut st.stack),
            racc: std::mem::take(&mut st.racc),
            gacc: std::mem::take(&mut st.gacc),
            fs: std::mem::take(&mut st.fs),
            unmodeled: std::mem::take(&mut st.unmodeled),
            defined: st.defined,
            xdef: st.xdef,
            xcls: st.xcls,
            x87_in: st.x87_in,
            x87_end: st.x87_cur,
            esp,
            exhausted: st.exhausted,
        };
        let touched = std::mem::take(&mut st.touched);
        let dirty = std::mem::take(&mut st.dirty);
        let zero = vec![0u8; PAGE as usize];
        for p in touched {
            let _ = self.emu.mem_write(p as u64, &zero);
        }
        for (page, bytes) in dirty {
            let _ = self.emu.mem_write(page, &bytes);
        }
        Ok(report)
    }
}
