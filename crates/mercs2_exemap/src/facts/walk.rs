//! One function read instruction by instruction: what it takes, which memory it touches and what it calls.
//!
//! Every way through the function is followed until nothing new is learnt about any instruction another one jumps to
//! ([`State::join`]); the facts are then written down in one last pass over the settled states.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use iced_x86::{
    Decoder, DecoderOptions, FlowControl, Instruction, InstructionInfoFactory, MemorySize, Mnemonic, OpAccess, OpKind, Register, UsedMemory,
};

use super::state::{State, EBP, ESP};
use super::value::{Base, Param, Place, Val};
use crate::reachscan::CodeMap;

/// How the bytes at a place are read or written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Type {
    Byte,
    TwoBytes,
    /// A plain move of four bytes says nothing about what they are.
    FourBytes,
    EightBytes,
    Integer,
    Float,
    Double,
    /// Four floats moved at once.
    Vector,
    Pointer,
    /// A string instruction: as many bytes as its count says.
    Block,
}

impl Type {
    pub fn name(self) -> &'static str {
        match self {
            Type::Byte => "byte",
            Type::TwoBytes => "2 bytes",
            Type::FourBytes => "4 bytes",
            Type::EightBytes => "8 bytes",
            Type::Integer => "integer",
            Type::Float => "float",
            Type::Double => "double",
            Type::Vector => "vector",
            Type::Pointer => "pointer",
            Type::Block => "block",
        }
    }

    /// The names of `types`, without the plain move when something says more.
    pub fn names(types: &BTreeSet<Type>) -> Vec<&'static str> {
        types.iter().filter(|t| types.len() == 1 || **t != Type::FourBytes).map(|t| t.name()).collect()
    }

    fn of(i: &Instruction, size: MemorySize) -> Type {
        if i.has_rep_prefix() || i.has_repne_prefix() {
            return Type::Block;
        }
        let whole_number = matches!(
            i.mnemonic(),
            Mnemonic::Fild | Mnemonic::Fist | Mnemonic::Fistp | Mnemonic::Fisttp | Mnemonic::Fiadd | Mnemonic::Fimul | Mnemonic::Fisub | Mnemonic::Fidiv | Mnemonic::Cvtsi2ss | Mnemonic::Cvtsi2sd | Mnemonic::Imul | Mnemonic::Idiv
        );
        match (size.size(), size) {
            (4, _) if whole_number => Type::Integer,
            (_, MemorySize::Float32) => Type::Float,
            (_, MemorySize::Float64) => Type::Double,
            (1, _) => Type::Byte,
            (2, _) => Type::TwoBytes,
            (4, _) => Type::FourBytes,
            (8, _) => Type::EightBytes,
            (16, _) => Type::Vector,
            _ => Type::Block,
        }
    }
}

/// One read or write of memory that is not the function's own stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Access {
    pub site: u32,
    pub place: Place,
    pub ty: Type,
    pub read: bool,
    pub write: bool,
}

/// What a call goes through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Function(u32),
    /// The function pointer at `slot` of the table that `object` points to with its first dword.
    Table { object: Place, slot: i32 },
    /// The function pointer at a fixed address (an import, or a slot the program fills in).
    Slot(u32),
    /// A function pointer read from this place.
    Pointer(Place),
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub site: u32,
    pub target: Target,
    /// The function ends with it: the callee returns to this function's caller.
    pub tail: bool,
    /// What each parameter of the callee is given.
    pub passes: Vec<(Param, Val)>,
}

/// What a caller needs to know about a function it calls.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub params: BTreeMap<Param, BTreeSet<Type>>,
    /// Bytes of arguments it takes off the stack; `None` when its ends disagree or none is known.
    pub cleans: Option<u32>,
    /// The registers that leave as they came.
    pub keeps: [bool; 8],
    /// Values left on the x87 stack, less those taken from it.
    pub fpu: Option<i32>,
    pub returns: bool,
    pub frame: Option<Frame>,
}

/// How a compiler helper makes room for its caller's locals, by the count in `EAX`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame {
    /// The stack pointer goes down by the count.
    Exact,
    /// By the count and what aligns it.
    Aligned,
}

impl Summary {
    /// What holds in both this and a later reading of the same function.
    pub fn widened(&self, later: &Summary) -> Summary {
        let mut params = self.params.clone();
        for (q, types) in &later.params {
            params.entry(*q).or_default().extend(types);
        }
        Summary {
            params,
            cleans: self.cleans.filter(|_| self.cleans == later.cleans),
            keeps: std::array::from_fn(|n| self.keeps[n] && later.keeps[n]),
            fpu: self.fpu.filter(|_| self.fpu == later.fpu),
            returns: self.returns || later.returns,
            frame: self.frame.or(later.frame),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub summary: Summary,
    pub accesses: Vec<Access>,
    /// Places whose value is used as an address.
    pub pointers: Vec<Place>,
    pub calls: Vec<Call>,
    /// The calls whose `EAX` result is used.
    pub results_used: BTreeSet<u32>,
    /// The calls whose `XMM0` is used afterwards.
    pub xmm0_used: BTreeSet<u32>,
    /// The calls whose `EAX` result is still in `EAX` where the function ends.
    pub results_given_back: BTreeSet<u32>,
    /// `EAX` is untouched at every end: nothing is returned in it.
    pub leaves_eax: bool,
    /// The same of `XMM0`.
    pub leaves_xmm0: bool,
    /// The stack is where it was on entry at every end that was reached, so the arguments counted from it are right.
    pub stack_checked: bool,
    /// Something this reading does not follow (a stack switch, SecuROM's `push; jmp`), with its site.
    pub not_followed: Option<(u32, &'static str)>,
}

/// `EBX`, `EBP`, `ESI` and `EDI` belong to the caller.
fn kept_by_convention(n: usize) -> bool {
    n == 3 || n >= 5
}

/// An instruction that replaces part of its first register and leaves the rest: that is not a use of what was there.
fn keeps_the_rest(m: Mnemonic) -> bool {
    use Mnemonic::*;
    matches!(m, Movss | Movsd | Movlps | Movlpd | Movhps | Movhpd | Cvtsi2ss | Cvtsi2sd | Cvtss2sd | Cvtsd2ss | Sqrtss | Sqrtsd | Rsqrtss | Rcpss)
}

fn full(r: Register) -> Option<usize> {
    let f = r.full_register32();
    f.is_gpr32().then(|| f.number())
}

fn reads(a: OpAccess) -> bool {
    matches!(a, OpAccess::Read | OpAccess::CondRead | OpAccess::ReadWrite | OpAccess::ReadCondWrite)
}

fn writes(a: OpAccess) -> bool {
    matches!(a, OpAccess::Write | OpAccess::CondWrite | OpAccess::ReadWrite | OpAccess::ReadCondWrite)
}

/// The instructions in `ranges`, by address.
fn instructions(code: &CodeMap, ranges: &[(u32, u32)]) -> BTreeMap<u32, Instruction> {
    let mut out = BTreeMap::new();
    for &(from, to) in ranges {
        let Some(bytes) = code.slice(from, (to - from) as usize) else { continue };
        for i in Decoder::with_ip(32, bytes, from as u64, DecoderOptions::NONE).iter() {
            out.insert(i.ip() as u32, i);
        }
    }
    out
}

/// Where a way through the function goes on after an instruction.
enum Next {
    /// To the following instruction, and to these.
    Also(Vec<u32>),
    Only(Vec<u32>),
}

struct Walk<'a> {
    code: &'a CodeMap,
    known: &'a HashMap<u32, Summary>,
    instrs: BTreeMap<u32, Instruction>,
    /// The registers this function pops: a push of one it never pops hands it over, and does not put it away.
    pops: [bool; 8],
    info: InstructionInfoFactory,
    facts: Facts,
    /// Every end reached: stack position, bytes cleaned, the registers and the x87 stack.
    ends: Vec<(State, Option<u32>)>,
    frame: Option<Frame>,
}

/// Read the function at `va`, whose instructions lie in `ranges` ([`crate::reachscan::decode_function`]). `known` holds
/// what is known so far about the functions it may call.
pub fn read(code: &CodeMap, va: u32, ranges: &[(u32, u32)], known: &HashMap<u32, Summary>) -> Facts {
    let instrs = instructions(code, ranges);
    let mut pops = [false; 8];
    for i in instrs.values().filter(|i| i.mnemonic() == Mnemonic::Pop && i.op0_kind() == OpKind::Register) {
        if let Some(n) = full(i.op0_register()) {
            pops[n] = true;
        }
    }
    let mut w = Walk { code, known, instrs, pops, info: InstructionInfoFactory::new(), facts: Facts::default(), ends: Vec::new(), frame: None };
    if w.instrs.values().any(|i| i.mnemonic() == Mnemonic::Xchg && (0..2).any(|n| i.op_kind(n) == OpKind::Register && i.op_register(n) == Register::ESP)) {
        w.frame = Some(Frame::Exact);
    }
    let leaders = w.leaders(va);
    let mut settled: BTreeMap<u32, State> = BTreeMap::from([(va, State::entry())]);
    let mut work = BTreeSet::from([va]);
    while let Some(at) = work.pop_first() {
        for (to, state) in w.run(at, settled[&at].clone(), &leaders) {
            match settled.get_mut(&to) {
                Some(s) => {
                    if s.join(&state) {
                        work.insert(to);
                    }
                }
                None => {
                    settled.insert(to, state);
                    work.insert(to);
                }
            }
        }
    }
    // Once more over the settled states, keeping what is seen.
    w.facts = Facts::default();
    w.ends.clear();
    for (at, state) in settled {
        w.run(at, state, &leaders);
    }
    w.finish()
}

impl Walk<'_> {
    /// The addresses another instruction jumps to.
    fn leaders(&self, va: u32) -> BTreeSet<u32> {
        let mut out = BTreeSet::from([va]);
        for i in self.instrs.values() {
            match i.flow_control() {
                FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch if i.op0_kind() == OpKind::NearBranch32 => {
                    out.insert(i.near_branch_target() as u32);
                }
                FlowControl::IndirectBranch => out.extend(self.switch_targets(i)),
                _ => {}
            }
        }
        out
    }

    /// The entries of the jump table `jmp [table + reg*4]` reads, as far as they are instructions of this function.
    fn switch_targets(&self, i: &Instruction) -> Vec<u32> {
        if i.op0_kind() != OpKind::Memory || i.memory_base() != Register::None || i.memory_index() == Register::None || i.memory_index_scale() != 4 {
            return Vec::new();
        }
        let table = i.memory_displacement64() as u32;
        (0..4096).map_while(|k| self.code.u32_at(table.wrapping_add(4 * k)).filter(|t| self.instrs.contains_key(t))).collect()
    }

    /// Follow one stretch of code from `at` until it ends or meets a leader; the states it brings to other leaders.
    fn run(&mut self, at: u32, mut s: State, leaders: &BTreeSet<u32>) -> Vec<(u32, State)> {
        let mut out = Vec::new();
        let mut a = at;
        loop {
            let Some(&i) = self.instrs.get(&a) else { return out };
            match self.step(&i, &mut s) {
                Next::Also(targets) => out.extend(targets.into_iter().map(|t| (t, s.clone()))),
                Next::Only(targets) => {
                    out.extend(targets.into_iter().map(|t| (t, s.clone())));
                    return out;
                }
            }
            a = i.next_ip() as u32;
            if leaders.contains(&a) {
                out.push((a, s));
                return out;
            }
        }
    }

    fn not_followed(&mut self, site: u32, why: &'static str) {
        self.facts.not_followed.get_or_insert((site, why));
    }

    /// A value is used as something of type `ty`.
    fn consume(&mut self, v: &Val, ty: Type) {
        let Val::At(p) = v else { return };
        match &p.base {
            Base::Param(q) => {
                self.facts.summary.params.entry(*q).or_default().insert(ty);
            }
            Base::Returned(site) => {
                self.facts.results_used.insert(*site);
            }
            Base::ReturnedFloat(site) => {
                self.facts.xmm0_used.insert(*site);
            }
            Base::Load(from) if ty == Type::Pointer && !self.facts.pointers.contains(from) => self.facts.pointers.push((**from).clone()),
            _ => {}
        }
    }

    /// A result that is copied is wanted, also where it later meets another one and the two can no longer be told apart.
    fn result_kept(&mut self, v: &Val) {
        if let Val::At(Place { base: Base::Returned(site), .. }) = v {
            self.facts.results_used.insert(*site);
        }
    }

    /// The address a memory operand names, with the registers that make it up counted as used when `used`.
    fn address(&mut self, base: Register, index: Register, disp: i32, s: &State, used: bool) -> Val {
        let get = |r: Register| full(r).map(|n| s.regs[n].clone());
        let (b, x) = (get(base), get(index));
        let (mut from, by) = match (b, x) {
            (None, None) => return Val::Const(disp as u32),
            (Some(b), None) => (b, None),
            (None, Some(x)) => (Val::Const(0), Some(x)),
            // The one that is known to point somewhere is the base.
            (Some(b), Some(x)) if !matches!(b, Val::At(_)) && matches!(x, Val::At(_)) => (x, Some(b)),
            (Some(b), Some(x)) => (b, Some(x)),
        };
        if used {
            self.consume(&from, Type::Pointer);
            if let Some(by) = &by {
                self.consume(by, Type::Integer);
            }
        }
        from = from.plus(disp);
        match by {
            None => from,
            Some(Val::Const(0)) => from,
            Some(_) => match from {
                Val::Const(c) => Val::At(Place { base: Base::Global, off: c as i32, varies: true }),
                v => v.plus_something(),
            },
        }
    }

    /// A read or a write of memory; what was read, when it is a dword.
    fn touch(&mut self, i: &Instruction, m: &UsedMemory, s: &mut State) -> Val {
        if m.segment() == Register::FS || m.segment() == Register::GS {
            return Val::Unknown;
        }
        let at = self.address(m.base(), m.index(), m.displacement() as i32, s, true);
        let (read, write) = (reads(m.access()), writes(m.access()));
        let (ty, bytes) = (Type::of(i, m.memory_size()), m.memory_size().size());
        let Some(place) = at.place() else { return Val::Unknown };
        if !(read || write) {
            return Val::Unknown;
        }
        if place.is_stack() {
            let v = s.read(&place);
            if read {
                if let Some(q) = s.param_at(&place) {
                    self.facts.summary.params.entry(q).or_default().insert(ty);
                }
            }
            if write {
                s.write(&place, if ty == Type::Block { 0x40 } else { bytes }, Val::Unknown);
            }
            return if bytes == 4 { v } else { Val::Unknown };
        }
        self.facts.accesses.push(Access { site: i.ip32(), place: place.clone(), ty, read, write });
        if bytes == 4 { place.loaded() } else { Val::Unknown }
    }

    fn step(&mut self, i: &Instruction, s: &mut State) -> Next {
        let site = i.ip32();
        match i.flow_control() {
            FlowControl::Next => {}
            FlowControl::Return => {
                self.end(s, Some(if i.op_count() == 1 { i.immediate(0) as u32 } else { 0 }));
                return Next::Only(Vec::new());
            }
            FlowControl::ConditionalBranch => {
                let t = i.near_branch_target() as u32;
                if self.instrs.contains_key(&t) {
                    return Next::Also(vec![t]);
                }
                self.call(i, Target::Function(t), &mut s.clone(), true);
                return Next::Also(Vec::new());
            }
            FlowControl::UnconditionalBranch => {
                let t = i.near_branch_target() as u32;
                if self.instrs.contains_key(&t) {
                    return Next::Only(vec![t]);
                }
                if matches!(s.top(0), Val::Const(back) if self.instrs.contains_key(&back)) {
                    self.not_followed(site, "push of an address of its own, then a jump");
                }
                self.call(i, Target::Function(t), s, true);
                return Next::Only(Vec::new());
            }
            FlowControl::IndirectBranch => {
                let targets = self.switch_targets(i);
                if !targets.is_empty() {
                    if let Some(n) = full(i.memory_index()) {
                        self.consume(&s.regs[n].clone(), Type::Integer);
                    }
                    return Next::Only(targets);
                }
                let target = self.indirect_target(i, s);
                self.call(i, target, s, true);
                return Next::Only(Vec::new());
            }
            FlowControl::Call => {
                self.call(i, Target::Function(i.near_branch_target() as u32), s, false);
                return if self.returns(i.near_branch_target() as u32) { Next::Also(Vec::new()) } else { Next::Only(Vec::new()) };
            }
            FlowControl::IndirectCall => {
                let target = self.indirect_target(i, s);
                self.call(i, target, s, false);
                return Next::Also(Vec::new());
            }
            FlowControl::Interrupt | FlowControl::Exception | FlowControl::XbeginXabortXend => return Next::Only(Vec::new()),
        }
        self.plain(i, s);
        Next::Also(Vec::new())
    }

    fn returns(&self, va: u32) -> bool {
        self.known.get(&va).is_none_or(|k| k.returns)
    }

    fn plain(&mut self, i: &Instruction, s: &mut State) {
        let same = i.op_count() == 2 && i.op0_kind() == OpKind::Register && i.op1_kind() == OpKind::Register && i.op0_register() == i.op1_register();
        let to = (i.op_count() > 0 && i.op0_kind() == OpKind::Register && i.op0_register().is_gpr32()).then(|| i.op0_register().number());
        let number = (i.op_count() == 2).then(|| i.op1_kind()).filter(|k| matches!(k, OpKind::Immediate32 | OpKind::Immediate8to32)).map(|_| i.immediate(1) as i32);
        let started = !matches!(i.mnemonic(), Mnemonic::Push) && to != Some(ESP) && to != Some(EBP) && i.segment_prefix() != Register::FS;
        if started {
            s.prologue = false;
        }
        if s.prologue && i.segment_prefix() == Register::FS {
            // The constants pushed so far set up an exception handler.
            s.pending = 0;
        }
        match (i.mnemonic(), to, number) {
            (Mnemonic::Push, ..) => return self.push(i, s),
            (Mnemonic::Pop, Some(n), _) => {
                s.regs[n] = s.pop();
                s.pending = (s.pending - 4).max(0);
                return;
            }
            (Mnemonic::Leave, ..) => {
                s.regs[ESP] = s.regs[EBP].clone();
                s.regs[EBP] = s.pop();
                s.pending = 0;
                return;
            }
            (Mnemonic::Xor | Mnemonic::Sub, Some(n), _) if same => {
                s.regs[n] = Val::Const(0);
                return;
            }
            (Mnemonic::Mov, Some(n), Some(c)) => {
                s.regs[n] = Val::Const(c as u32);
                return;
            }
            // `or eax, -1` is how the compiler writes -1: what was there is not read.
            (Mnemonic::Or, Some(n), Some(-1)) | (Mnemonic::And, Some(n), Some(0)) if n != ESP => {
                s.regs[n] = Val::Const(i.immediate(1) as u32);
                return;
            }
            (Mnemonic::Mov, Some(n), None) if i.op1_kind() == OpKind::Register => {
                s.regs[n] = full(i.op1_register()).map_or(Val::Unknown, |r| s.regs[r].clone());
                self.result_kept(&s.regs[n].clone());
                return;
            }
            (Mnemonic::Lea, Some(n), _) => {
                s.regs[n] = self.address(i.memory_base(), i.memory_index(), i.memory_displacement32() as i32, s, false);
                return;
            }
            (Mnemonic::And, Some(ESP), _) => {
                s.regs[ESP] = Val::At(Place::new(Base::Aligned, 0));
                return;
            }
            (Mnemonic::Add, Some(n), Some(c)) => return self.moved(i, s, n, c),
            (Mnemonic::Sub, Some(n), Some(c)) => return self.moved(i, s, n, c.wrapping_neg()),
            (Mnemonic::Inc, Some(n), _) => return self.moved(i, s, n, 1),
            (Mnemonic::Dec, Some(n), _) => return self.moved(i, s, n, -1),
            (Mnemonic::Pushad | Mnemonic::Popad | Mnemonic::Enter, ..) => self.not_followed(i.ip32(), "pushad, popad or enter"),
            _ => {}
        }
        self.general(i, s, to, same);
    }

    fn moved(&mut self, i: &Instruction, s: &mut State, n: usize, by: i32) {
        s.regs[n] = s.regs[n].plus(by);
        if n != ESP {
            return;
        }
        if by > 0 {
            s.pending = (s.pending - by).max(0);
        } else if by >= -16 && !s.prologue {
            // `sub esp, 4; fstp [esp]` hands over a float.
            let next = self.instrs.get(&(i.next_ip() as u32));
            if next.is_some_and(|x| x.op_count() > 0 && x.op0_kind() == OpKind::Memory && x.memory_base() == Register::ESP && x.memory_displacement32() == 0) {
                s.pending -= by;
            }
        }
    }

    fn push(&mut self, i: &Instruction, s: &mut State) {
        let v = match i.op0_kind() {
            OpKind::Register => full(i.op0_register()).map_or(Val::Unknown, |n| s.regs[n].clone()),
            OpKind::Memory => {
                // The address is worked out before the push moves the stack pointer.
                let info = self.info.info(i).used_memory().to_vec();
                let from = info.iter().find(|m| reads(m.access()));
                from.map_or(Val::Unknown, |m| self.touch(i, m, s))
            }
            _ => Val::Const(i.immediate(0) as u32),
        };
        let saved = matches!(v.as_param(), Some(Param::Reg(n)) if kept_by_convention(n as usize) && (self.pops[n as usize] || s.prologue));
        if !saved && (!s.prologue || matches!(v, Val::Const(_))) {
            s.pending += 4;
        }
        s.push(v);
    }

    /// Every instruction without a rule of its own: its operands are used, and what it writes is unknown unless it is a
    /// plain move of a dword.
    fn general(&mut self, i: &Instruction, s: &mut State, to: Option<usize>, same: bool) {
        let info = self.info.info(i);
        let memory: Vec<UsedMemory> = info.used_memory().to_vec();
        let registers: Vec<_> = info.used_registers().to_vec();
        let explicit: Vec<Register> = (0..i.op_count()).filter(|n| i.op_kind(*n) == OpKind::Register && reads(info.op_access(*n))).map(|n| i.op_register(n)).collect();
        let addresses: Vec<Register> = memory.iter().flat_map(|m| [m.base(), m.index()]).collect();
        let is_move = matches!(i.mnemonic(), Mnemonic::Mov);
        let stored = (is_move && i.op1_kind() == OpKind::Register).then(|| full(i.op1_register())).flatten().filter(|_| i.op1_register().is_gpr32()).map(|n| s.regs[n].clone());
        // A register cleared by itself is not read.
        let cleared = same && matches!(i.mnemonic(), Mnemonic::Xorps | Mnemonic::Xorpd | Mnemonic::Pxor | Mnemonic::Sbb | Mnemonic::Xor | Mnemonic::Sub);
        for r in &registers {
            let (reg, access) = (r.register(), r.access());
            if !reads(access) || cleared || (addresses.contains(&reg) && !explicit.contains(&reg)) {
                continue;
            }
            if let Some(n) = full(reg).filter(|n| *n != ESP) {
                // A register put away on the function's own stack is not used by that.
                let kept = stored.is_some() && memory.iter().all(|m| self.address(m.base(), m.index(), m.displacement() as i32, s, false).place().is_some_and(|p| p.is_stack()));
                if !kept {
                    let ty = match reg.size() {
                        1 => Type::Byte,
                        2 => Type::TwoBytes,
                        _ if matches!(i.mnemonic(), Mnemonic::Cvtsi2ss | Mnemonic::Imul | Mnemonic::Idiv) => Type::Integer,
                        _ => Type::FourBytes,
                    };
                    self.consume(&s.regs[n].clone(), ty);
                }
            } else if reg.is_xmm() && reg.number() < 8 {
                let only_kept = keeps_the_rest(i.mnemonic()) && i.op0_register() == reg && !(i.op1_kind() == OpKind::Register && i.op1_register() == reg);
                if only_kept {
                    continue;
                }
                self.consume(&s.xmm[reg.number()].clone(), Type::Float);
            } else if (Register::ST0..=Register::ST7).contains(&reg) {
                let n = reg as i32 - Register::ST0 as i32;
                if let Some(q) = s.fpu.map(|d| n - d).filter(|q| *q >= 0) {
                    self.facts.summary.params.entry(Param::Float(q as u8)).or_default().insert(Type::Float);
                }
            }
        }
        let mut loaded = Val::Unknown;
        for m in &memory {
            loaded = self.touch(i, m, s);
            if let (Some(v), true) = (&stored, writes(m.access())) {
                if let Some(p) = self.address(m.base(), m.index(), m.displacement() as i32, s, false).place().filter(Place::is_stack) {
                    self.result_kept(v);
                    s.write(&p, 4, v.clone());
                }
            }
        }
        let sum = (i.mnemonic() == Mnemonic::Add && i.op1_kind() == OpKind::Register).then(|| (to, full(i.op1_register())));
        let sum = match sum {
            Some((Some(a), Some(b))) => match (&s.regs[a], &s.regs[b]) {
                (v, Val::Const(c)) => v.plus(*c as i32),
                (Val::Const(c), v) => v.plus(*c as i32),
                (Val::At(_), Val::At(_)) => Val::Unknown,
                (v @ Val::At(_), _) | (_, v @ Val::At(_)) => v.plus_something(),
                _ => Val::Unknown,
            },
            _ => Val::Unknown,
        };
        for r in &registers {
            if !writes(r.access()) {
                continue;
            }
            if let Some(n) = full(r.register()) {
                s.regs[n] = Val::Unknown;
            } else if r.register().is_xmm() && r.register().number() < 8 {
                s.xmm[r.register().number()] = if i.mnemonic() == Mnemonic::Movss && i.op1_kind() == OpKind::Memory { loaded.clone() } else { Val::Unknown };
            }
        }
        if let Some(n) = to {
            if is_move {
                s.regs[n] = loaded;
            } else if i.mnemonic() == Mnemonic::Add {
                s.regs[n] = sum;
            }
            if n == ESP {
                self.not_followed(i.ip32(), "the stack pointer is set from something else");
            }
        }
        let fpu = i.fpu_stack_increment_info();
        if fpu.conditional() || (fpu.writes_top() && fpu.increment() == 0) {
            s.fpu = None;
        } else {
            s.fpu = s.fpu.map(|d| d - fpu.increment());
        }
    }

    fn indirect_target(&mut self, i: &Instruction, s: &State) -> Target {
        let through = match i.op0_kind() {
            OpKind::Register => {
                let v = full(i.op0_register()).map_or(Val::Unknown, |n| s.regs[n].clone());
                self.consume(&v, Type::Pointer);
                match v {
                    Val::At(Place { base: Base::Load(p), off: 0, varies: false }) => (*p).clone(),
                    Val::Const(c) => return Target::Function(c),
                    Val::At(p) => return Target::Pointer(p),
                    Val::Unknown => return Target::Unknown,
                }
            }
            _ => match self.address(i.memory_base(), i.memory_index(), i.memory_displacement32() as i32, s, true).place() {
                Some(p) if p.is_stack() => match s.read(&p) {
                    Val::At(p) => return Target::Pointer(p),
                    _ => return Target::Unknown,
                },
                Some(p) => p,
                None => return Target::Unknown,
            },
        };
        match &through {
            Place { base: Base::Global, off, varies: false } => Target::Slot(*off as u32),
            Place { base: Base::Load(object), off, varies: false } if object.base != Base::Global => Target::Table { object: (**object).clone(), slot: *off },
            _ => Target::Pointer(through),
        }
    }

    fn call(&mut self, i: &Instruction, target: Target, s: &mut State, tail: bool) {
        let site = i.ip32();
        s.prologue = false;
        // On a jump the return address is already on the stack.
        let under = if tail { 0 } else { -4 };
        // A jump with the stack still in use goes to another part of the same function: its offsets are not arguments.
        let shares_frame = tail && s.regs[ESP] != State::entry().regs[ESP];
        if shares_frame {
            self.not_followed(site, "jumps to code that shares its stack frame");
        }
        let known = match target {
            Target::Function(va) => self.known.get(&va),
            _ => None,
        };
        let mut passes: Vec<(Param, Val, BTreeSet<Type>)> = Vec::new();
        match known {
            Some(k) => {
                for (q, types) in k.params.iter().filter(|(q, _)| !(shares_frame && matches!(q, Param::Stack(_)))) {
                    let v = match q {
                        Param::Reg(n) => s.regs[*n as usize].clone(),
                        Param::Xmm(n) => s.xmm[*n as usize].clone(),
                        Param::Stack(n) => s.top(*n as i32 + under),
                        Param::Float(n) => {
                            // More x87 values than this function made: they were handed to it.
                            if let Some(r) = s.fpu.map(|d| *n as i32 - d).filter(|r| *r >= 0) {
                                self.facts.summary.params.entry(Param::Float(r as u8)).or_default().insert(Type::Float);
                            }
                            Val::Unknown
                        }
                    };
                    passes.push((*q, v, types.clone()));
                }
            }
            None => {
                if let Target::Table { object, .. } = &target {
                    if s.regs[1].place().as_ref() == Some(object) {
                        passes.push((Param::Reg(1), s.regs[1].clone(), BTreeSet::from([Type::Pointer])));
                    }
                }
                for n in 0..s.pending / 4 {
                    passes.push((Param::Stack(4 + 4 * n as u32), s.top(4 * n + if tail { 4 } else { 0 }), BTreeSet::from([Type::FourBytes])));
                }
            }
        }
        for (_, v, types) in &passes {
            for t in types {
                self.consume(v, *t);
            }
            if let Some(p) = v.place() {
                s.may_be_written(&p);
            }
        }
        self.facts.calls.push(Call { site, target: target.clone(), tail, passes: passes.into_iter().map(|(q, v, _)| (q, v)).collect() });
        let frame = known.and_then(|k| k.frame);
        if tail {
            if frame.is_some() {
                self.frame = Some(Frame::Aligned);
            }
            let cleans = known.and_then(|k| k.cleans);
            let known_keeps = known.map(|k| k.keeps);
            for n in 0..8 {
                if n != ESP && !known_keeps.map_or(kept_by_convention(n), |k| k[n]) {
                    s.regs[n] = Val::Unknown;
                }
            }
            s.fpu = match (s.fpu, known.and_then(|k| k.fpu)) {
                (Some(a), Some(b)) => Some(a + b),
                _ => None,
            };
            if known.is_none_or(|k| k.returns) {
                self.end(s, cleans);
            }
            return;
        }
        let cleans = match known {
            Some(Summary { cleans: Some(n), .. }) => *n as i32,
            _ if self.caller_cleans(i, &target, s.pending) => 0,
            _ => s.pending,
        };
        let taken = known.map_or(s.pending, |k| 4 * k.params.keys().filter(|q| matches!(q, Param::Stack(_))).count() as i32);
        s.regs[ESP] = match (frame, &s.regs[0]) {
            (None, _) => s.regs[ESP].plus(cleans),
            (Some(Frame::Exact), Val::Const(room)) => s.regs[ESP].plus((*room as i32).wrapping_neg()),
            (Some(_), _) => Val::At(Place::new(Base::Aligned, 0)),
        };
        s.pending = (s.pending - cleans.max(taken)).max(0);
        for n in [0usize, 1, 2, 3, 5, 6, 7] {
            if !known.map_or(kept_by_convention(n), |k| k.keeps[n]) {
                s.regs[n] = Val::Unknown;
            }
        }
        if !known.is_some_and(|k| k.keeps[0]) {
            s.regs[0] = Val::At(Place::new(Base::Returned(site), 0));
        }
        s.xmm = std::array::from_fn(|_| Val::Unknown);
        s.xmm[0] = Val::At(Place::new(Base::ReturnedFloat(site), 0));
        s.fpu = match (s.fpu, known.and_then(|k| k.fpu)) {
            (Some(a), Some(b)) => Some(a + b),
            _ => None,
        };
    }

    /// Whether the caller takes the arguments of a call to unknown code off the stack: the next instructions do it.
    /// A function called through an object's table takes its own.
    fn caller_cleans(&self, i: &Instruction, target: &Target, pending: i32) -> bool {
        if matches!(target, Target::Table { .. }) || pending == 0 {
            return false;
        }
        let mut a = i.next_ip() as u32;
        for _ in 0..3 {
            let Some(x) = self.instrs.get(&a) else { return false };
            if x.flow_control() != FlowControl::Next {
                return false;
            }
            if x.mnemonic() == Mnemonic::Add && x.op0_kind() == OpKind::Register && x.op0_register() == Register::ESP {
                return x.immediate(1) as i32 >= pending;
            }
            a = x.next_ip() as u32;
        }
        false
    }

    fn end(&mut self, s: &State, cleans: Option<u32>) {
        self.ends.push((s.clone(), cleans));
    }

    fn finish(mut self) -> Facts {
        let entry = State::entry();
        let f = &mut self.facts;
        f.summary.returns = !self.ends.is_empty();
        f.stack_checked = !self.ends.is_empty() && f.not_followed.is_none() && self.ends.iter().all(|(s, _)| s.regs[ESP] == entry.regs[ESP]);
        f.leaves_eax = !self.ends.is_empty() && self.ends.iter().all(|(s, _)| s.regs[0] == entry.regs[0]);
        f.leaves_xmm0 = !self.ends.is_empty() && self.ends.iter().all(|(s, _)| s.xmm[0] == entry.xmm[0]);
        f.summary.frame = self.frame;
        // Where the stack is lost, what was put away on it cannot be found again: there the calling convention is believed.
        f.summary.keeps = std::array::from_fn(|n| self.ends.iter().all(|(s, _)| s.regs[n] == entry.regs[n] || (s.regs[ESP] != entry.regs[ESP] && kept_by_convention(n))));
        // A function takes the same off the stack at every end, so an end that is not known says nothing against the others.
        let cleaned: BTreeSet<u32> = self.ends.iter().filter_map(|e| e.1).collect();
        f.summary.cleans = cleaned.first().copied().filter(|_| cleaned.len() == 1);
        let fpu: BTreeSet<_> = self.ends.iter().map(|(s, _)| s.fpu).collect();
        f.summary.fpu = fpu.first().copied().flatten().filter(|_| fpu.len() == 1);
        for (s, _) in &self.ends {
            if let Val::At(Place { base: Base::Returned(site), .. }) = &s.regs[0] {
                f.results_given_back.insert(*site);
            }
        }
        // A register that leaves as it came and is only put away is no parameter; the stack pointer never is one.
        f.summary.params.remove(&Param::Reg(ESP as u8));
        f.accesses.sort_by_key(|a| a.site);
        f.accesses.dedup();
        f.calls.sort_by_key(|c| c.site);
        self.facts
    }
}

#[cfg(test)]
#[path = "walk_tests.rs"]
mod tests;
