//! The emulator behind `fn-vectors`: the exe's image mapped once in Unicorn, then one function run per
//! call with registers, stack, argument buffers and the x87 control word set, and what it did reported.
//!
//! Memory of a case: the image at its base (a write is undone after the case, so one machine runs
//! every case), the stack at `STACK_BASE`, the argument buffers in the pool at `POOL_BASE` (an access
//! inside the pool but outside the case's buffers is a fault), and nothing else — an access to any other
//! address is a fault, a fetch from one is the function leaving the image. Registers the case does not set
//! hold sentinels that point at unmapped memory, so a read through one names the register in the address.

use std::collections::{BTreeMap, BTreeSet};

use iced_x86::{Decoder, DecoderOptions, Formatter, IntelFormatter};
use unicorn_engine::{Arch, HookType, MemType, Mode, Prot, RegisterX86, Unicorn};

pub const POOL_BASE: u32 = 0x0E00_0000;
const POOL_SIZE: u32 = 0x0010_0000;
const STACK_BASE: u32 = 0x0F00_0000;
const STACK_SIZE: u32 = 0x0010_0000;
/// The stack pointer a case starts at; the return address is there.
pub const STACK_TOP: u32 = STACK_BASE + 0x000F_0000;
/// The return address: control arriving here means the function returned.
pub const RETURN_SENTINEL: u32 = 0x0EE0_0000;
/// How far below the stack pointer each case clears.
const STACK_WINDOW: u32 = 0x4000;
const STUB_BASE: u32 = 0x0D00_0000;
const STUB_DATA: u32 = STUB_BASE + 0x100;
const PAGE: u64 = 0x1000;
/// A general register a case can set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reg {
    Eax,
    Ecx,
    Edx,
    Ebx,
    Esi,
    Edi,
    Ebp,
}

impl Reg {
    pub fn parse(s: &str) -> Option<Reg> {
        Some(match s {
            "eax" => Reg::Eax,
            "ecx" => Reg::Ecx,
            "edx" => Reg::Edx,
            "ebx" => Reg::Ebx,
            "esi" => Reg::Esi,
            "edi" => Reg::Edi,
            "ebp" => Reg::Ebp,
            _ => return None,
        })
    }

    fn unicorn(self) -> RegisterX86 {
        match self {
            Reg::Eax => RegisterX86::EAX,
            Reg::Ecx => RegisterX86::ECX,
            Reg::Edx => RegisterX86::EDX,
            Reg::Ebx => RegisterX86::EBX,
            Reg::Esi => RegisterX86::ESI,
            Reg::Edi => RegisterX86::EDI,
            Reg::Ebp => RegisterX86::EBP,
        }
    }

    fn sentinel(self) -> u32 {
        match self {
            Reg::Eax => 0xA000_0000,
            Reg::Ecx => 0xC000_0000,
            Reg::Edx => 0xD000_0000,
            Reg::Ebx => 0xB000_0000,
            Reg::Esi => 0x5100_0000,
            Reg::Edi => 0x5200_0000,
            Reg::Ebp => 0x5300_0000,
        }
    }
}

const XMM: [RegisterX86; 8] = [
    RegisterX86::XMM0,
    RegisterX86::XMM1,
    RegisterX86::XMM2,
    RegisterX86::XMM3,
    RegisterX86::XMM4,
    RegisterX86::XMM5,
    RegisterX86::XMM6,
    RegisterX86::XMM7,
];

const ALL_REGS: [Reg; 7] = [Reg::Eax, Reg::Ecx, Reg::Edx, Reg::Ebx, Reg::Esi, Reg::Edi, Reg::Ebp];

/// A mapped image: runs of pages at virtual addresses, and the imports the image names.
pub struct MappedImage {
    pub runs: Vec<(u32, Vec<u8>)>,
    /// `(value held in the IAT slot, "dll!name")`.
    pub imports: Vec<(u32, String)>,
}

impl MappedImage {
    /// A raw image: `bytes` at `base`, as a capture's `image.bin` holds the process.
    pub fn raw(base: u32, bytes: &[u8]) -> MappedImage {
        MappedImage { runs: vec![(base, bytes.to_vec())], imports: Vec::new() }
    }

    /// A PE32 file mapped the way Windows would: headers and every section at its virtual address, the
    /// import table read for naming calls that leave the image.
    pub fn pe(file: &[u8]) -> Result<MappedImage, String> {
        let image = mercs2_exemap::image::Image::parse(file).map_err(|e| format!("{e}"))?;
        let base = image.pe.image_base;
        let headers = 0..image.pe.size_of_headers;
        let mut spans: Vec<std::ops::Range<u32>> = std::iter::once(headers).chain((0..image.pe.sections.len()).map(|i| image.section_extent(i))).collect();
        spans.sort_by_key(|r| r.start);
        let mut runs: Vec<(u32, Vec<u8>)> = Vec::new();
        for r in spans {
            let start = r.start & !0xFFF;
            let end = ((r.end as u64 + PAGE - 1) & !(PAGE - 1)) as u32;
            let mut bytes = Vec::new();
            for piece in image.view(start..end) {
                match piece.bytes {
                    Some(b) => bytes.extend_from_slice(&b),
                    None => bytes.resize(bytes.len() + (piece.rva.end - piece.rva.start) as usize, 0),
                }
            }
            match runs.last_mut() {
                Some((va, b)) if *va as u64 + b.len() as u64 > (base + start) as u64 => {
                    let off = (base + start - *va) as usize;
                    let take = (b.len() - off).min(bytes.len());
                    b[off..off + take].copy_from_slice(&bytes[..take]);
                    if bytes.len() > take {
                        b.extend_from_slice(&bytes[take..]);
                    }
                }
                Some((va, b)) if *va as u64 + b.len() as u64 == (base + start) as u64 => b.extend_from_slice(&bytes),
                _ => runs.push((base + start, bytes)),
            }
        }
        let imports = read_imports(&image);
        Ok(MappedImage { runs, imports })
    }

    pub fn end(&self) -> u32 {
        self.runs.iter().map(|(va, b)| va + b.len() as u32).max().unwrap_or(0)
    }

    pub fn begin(&self) -> u32 {
        self.runs.iter().map(|(va, _)| *va).min().unwrap_or(0)
    }
}

fn read_imports(image: &mercs2_exemap::image::Image) -> Vec<(u32, String)> {
    let Ok((dir, size)) = image.pe.data_dir(1) else { return Vec::new() };
    if dir == 0 || size == 0 {
        return Vec::new();
    }
    let rd = |rva: u32, n: u32| image.mapped(rva..rva + n).ok();
    let u32_at = |rva: u32| rd(rva, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let cstr = |rva: u32| {
        let mut out = String::new();
        for i in 0..256 {
            match rd(rva + i, 1) {
                Some(b) if b[0] != 0 => out.push(b[0] as char),
                _ => break,
            }
        }
        out
    };
    let mut out = Vec::new();
    let mut d = dir;
    while let (Some(int), Some(name), Some(ft)) = (u32_at(d), u32_at(d + 12), u32_at(d + 16)) {
        if name == 0 && ft == 0 {
            break;
        }
        let dll = cstr(name);
        let names = if int != 0 { int } else { ft };
        for i in 0.. {
            let (Some(entry), Some(value)) = (u32_at(names + 4 * i), u32_at(ft + 4 * i)) else { break };
            if entry == 0 {
                break;
            }
            let label = if entry & 0x8000_0000 != 0 { format!("#{}", entry & 0xFFFF) } else { cstr(entry + 2) };
            out.push((value, format!("{dll}!{label}")));
        }
        d += 20;
    }
    out
}

/// What one case sets up.
pub struct Setup {
    pub entry: u32,
    pub regs: Vec<(Reg, u32)>,
    /// Stack words after the return address.
    pub stack: Vec<u8>,
    /// `(address in the pool, bytes)`.
    pub buffers: Vec<(u32, Vec<u8>)>,
    pub control_word: u16,
    pub max_steps: u64,
    /// Memory to read back after the run, `(address, length)`.
    pub watch: Vec<(u32, u32)>,
    /// Bytes to place in the image before the run (undone after it).
    pub pokes: Vec<(u32, Vec<u8>)>,
    /// A value on the x87 stack at entry: 4 bytes (an f32) or 8 (an f64), loaded by `fld`.
    pub st0: Option<Vec<u8>>,
    /// SSE registers at entry, `(register number 0..8, 16 bytes)`; the others are zero.
    pub xmm: Vec<(usize, [u8; 16])>,
    /// MXCSR at entry.
    pub mxcsr: u32,
}

/// How a run stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stop {
    Returned,
    Fault(String),
    Left { target: u32, import: Option<String>, from: u32 },
    Limit,
}

/// The state after a run.
pub struct Run {
    pub stop: Stop,
    pub eax: u32,
    pub ecx: u32,
    pub edx: u32,
    pub esp: u32,
    pub st0: [u8; 10],
    pub fpsw: u16,
    pub xmm0: [u8; 16],
    pub memory: Vec<Vec<u8>>,
}

/// The instructions a traced machine executed, and which instruction followed which.
#[derive(Default, Clone, Debug)]
pub struct Trace {
    pub executed: BTreeSet<u32>,
    pub edges: BTreeSet<(u32, u32)>,
    prev: u32,
}

struct State {
    stop: Option<Stop>,
    dirty: BTreeMap<u64, Vec<u8>>,
    buffers: Vec<(u64, u64)>,
    imports: Vec<(u32, String)>,
    trace: Option<Trace>,
}

pub struct Machine {
    emu: Unicorn<'static, State>,
}

fn fail(what: &'static str) -> impl Fn(unicorn_engine::uc_error) -> String {
    move |e| format!("{what}: {e:?}")
}

fn insn_text(uc: &Unicorn<State>, eip: u64) -> String {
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

impl Machine {
    pub fn new(image: &MappedImage) -> Result<Machine, String> {
        let (begin, end) = (image.begin() as u64, image.end() as u64);
        let state = State { stop: None, dirty: BTreeMap::new(), buffers: Vec::new(), imports: image.imports.clone(), trace: None };
        let mut emu = Unicorn::new_with_data(Arch::X86, Mode::MODE_32, state).map_err(fail("unicorn"))?;
        for (va, bytes) in &image.runs {
            let size = (bytes.len() as u64).next_multiple_of(PAGE);
            emu.mem_map(*va as u64, size, Prot::ALL).map_err(fail("map the image"))?;
            emu.mem_write(*va as u64, bytes).map_err(fail("load the image"))?;
        }
        emu.mem_map(STACK_BASE as u64, STACK_SIZE as u64, Prot::ALL).map_err(fail("map the stack"))?;
        emu.mem_map(POOL_BASE as u64, POOL_SIZE as u64, Prot::ALL).map_err(fail("map the pool"))?;
        emu.mem_map(STUB_BASE as u64, PAGE, Prot::ALL).map_err(fail("map the reset stub"))?;
        // fninit; cld
        emu.mem_write(STUB_BASE as u64, &[0xDB, 0xE3, 0xFC]).map_err(fail("write the reset stub"))?;
        // fld qword [STUB_DATA]; fld dword [STUB_DATA]
        let data = STUB_DATA.to_le_bytes();
        emu.mem_write(STUB_BASE as u64 + 0x10, &[0xDD, 0x05, data[0], data[1], data[2], data[3]]).map_err(fail("write the fld stub"))?;
        emu.mem_write(STUB_BASE as u64 + 0x20, &[0xD9, 0x05, data[0], data[1], data[2], data[3]]).map_err(fail("write the fld stub"))?;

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

        // The image's first write to a page keeps the page, so the case can be undone.
        emu.add_mem_hook(HookType::MEM_WRITE, begin, end.saturating_sub(1), |uc, _kind, address, size, _| {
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
            true
        })
        .map_err(fail("hook image writes"))?;

        emu.add_mem_hook(HookType::MEM_READ | HookType::MEM_WRITE, POOL_BASE as u64, (POOL_BASE + POOL_SIZE - 1) as u64, |uc, kind, address, size, _| {
            let end = address + size as u64;
            if uc.get_data().buffers.iter().any(|(b, e)| address >= *b && end <= *e) || uc.get_data().stop.is_some() {
                return true;
            }
            let eip = uc.reg_read(RegisterX86::EIP).unwrap_or(0);
            let what = if kind == MemType::WRITE { "write" } else { "read" };
            let text = format!("{what} {size}B outside the argument buffers at 0x{address:08X}, by 0x{eip:08X}: {}", insn_text(uc, eip));
            uc.get_data_mut().stop = Some(Stop::Fault(text));
            let _ = uc.emu_stop();
            true
        })
        .map_err(fail("hook the buffer pool"))?;
        Ok(Machine { emu })
    }

    /// Start recording every executed instruction and the transitions between them (one hook, added once).
    pub fn trace_on(&mut self) -> Result<(), String> {
        if self.emu.get_data().trace.is_some() {
            return Ok(());
        }
        self.emu.get_data_mut().trace = Some(Trace::default());
        self.emu
            .add_code_hook(1, 0, |uc, address, _size| {
                let at = address as u32;
                if let Some(t) = uc.get_data_mut().trace.as_mut() {
                    if t.prev != 0 {
                        t.edges.insert((t.prev, at));
                    }
                    t.executed.insert(at);
                    t.prev = at;
                }
            })
            .map_err(fail("hook the instructions"))?;
        Ok(())
    }

    /// What the traced runs since the last call executed; empty when tracing is off.
    pub fn take_trace(&mut self) -> Trace {
        match self.emu.get_data_mut().trace.as_mut() {
            Some(t) => std::mem::take(t),
            None => Trace::default(),
        }
    }

    fn restore(&mut self) {
        let dirty = std::mem::take(&mut self.emu.get_data_mut().dirty);
        for (page, bytes) in dirty {
            let _ = self.emu.mem_write(page, &bytes);
        }
    }

    pub fn run(&mut self, case: &Setup) -> Result<Run, String> {
        let emu = &mut self.emu;
        // fninit and cld through the stub, then the case's control word.
        emu.get_data_mut().stop = None;
        if let Some(t) = emu.get_data_mut().trace.as_mut() {
            t.prev = 0;
        }
        emu.reg_write(RegisterX86::ESP, STACK_TOP as u64).map_err(fail("set esp"))?;
        emu.emu_start(STUB_BASE as u64, STUB_BASE as u64 + 3, 0, 10).map_err(fail("reset the FPU"))?;
        emu.reg_write(RegisterX86::FPCW, case.control_word as u64).map_err(fail("set the control word"))?;
        if let Some(v) = &case.st0 {
            let at = match v.len() {
                8 => STUB_BASE as u64 + 0x10,
                4 => STUB_BASE as u64 + 0x20,
                n => return Err(format!("an x87 input is 4 or 8 bytes, not {n}")),
            };
            emu.mem_write(STUB_DATA as u64, v).map_err(fail("write the x87 input"))?;
            emu.emu_start(at, at + 6, 0, 10).map_err(fail("load the x87 input"))?;
        }
        emu.reg_write(RegisterX86::EFLAGS, 0x202).map_err(fail("set eflags"))?;
        emu.reg_write(RegisterX86::MXCSR, case.mxcsr as u64).map_err(fail("set mxcsr"))?;
        for (n, reg) in XMM.iter().enumerate() {
            let v = case.xmm.iter().find(|(i, _)| *i == n).map_or([0u8; 16], |(_, b)| *b);
            emu.reg_write_long(*reg, &v).map_err(fail("set an xmm register"))?;
        }
        for r in ALL_REGS {
            let v = case.regs.iter().find(|(c, _)| *c == r).map_or(r.sentinel(), |(_, v)| *v);
            emu.reg_write(r.unicorn(), v as u64).map_err(fail("set a register"))?;
        }
        // Locals a case leaves below the stack pointer are cleared, so a case gives one row alone or in a batch.
        emu.mem_write((STACK_TOP - STACK_WINDOW) as u64, &vec![0u8; (STACK_WINDOW + 0x1000) as usize]).map_err(fail("clear the stack"))?;
        let mut frame = RETURN_SENTINEL.to_le_bytes().to_vec();
        frame.extend_from_slice(&case.stack);
        emu.mem_write(STACK_TOP as u64, &frame).map_err(fail("write the stack"))?;
        let mut ranges = Vec::new();
        for (addr, bytes) in &case.buffers {
            if *addr < POOL_BASE || *addr as u64 + bytes.len() as u64 > (POOL_BASE + POOL_SIZE) as u64 {
                return Err(format!("buffer 0x{addr:08X}+{} is outside the pool", bytes.len()));
            }
            emu.mem_write(*addr as u64, bytes).map_err(fail("write a buffer"))?;
            ranges.push((*addr as u64, *addr as u64 + bytes.len() as u64));
        }
        emu.get_data_mut().buffers = ranges;
        for (addr, bytes) in &case.pokes {
            // go through the write hook's bookkeeping by hand: the hook only sees guest writes
            let page = *addr as u64 & !(PAGE - 1);
            let span = ((*addr as u64 + bytes.len() as u64 + PAGE - 1) & !(PAGE - 1)) - page;
            let mut p = page;
            while p < page + span {
                if !emu.get_data().dirty.contains_key(&p) {
                    let original = emu.mem_read_as_vec(p, PAGE as usize).map_err(fail("read before a poke"))?;
                    emu.get_data_mut().dirty.insert(p, original);
                }
                p += PAGE;
            }
            emu.mem_write(*addr as u64, bytes).map_err(fail("poke"))?;
        }

        let started = emu.emu_start(case.entry as u64, RETURN_SENTINEL as u64, 0, case.max_steps as usize);
        let eip = emu.reg_read(RegisterX86::EIP).unwrap_or(0);
        let stop = match (emu.get_data_mut().stop.take(), started) {
            (Some(s), _) => s,
            (None, Ok(())) if eip == RETURN_SENTINEL as u64 => Stop::Returned,
            (None, Ok(())) => Stop::Limit,
            (None, Err(e)) => Stop::Fault(format!("{e:?} at 0x{eip:08X}: {}", insn_text(emu, eip))),
        };
        let r = |reg: RegisterX86| emu.reg_read(reg).unwrap_or(0) as u32;
        let mut st0 = [0u8; 10];
        if let Ok(b) = emu.reg_read_long(RegisterX86::ST0) {
            let n = b.len().min(10);
            st0[..n].copy_from_slice(&b[..n]);
        }
        let mut xmm0 = [0u8; 16];
        if let Ok(b) = emu.reg_read_long(RegisterX86::XMM0) {
            let n = b.len().min(16);
            xmm0[..n].copy_from_slice(&b[..n]);
        }
        let mut memory = Vec::new();
        for (addr, len) in &case.watch {
            memory.push(emu.mem_read_as_vec(*addr as u64, *len as usize).unwrap_or_default());
        }
        let run = Run {
            stop,
            eax: r(RegisterX86::EAX),
            ecx: r(RegisterX86::ECX),
            edx: r(RegisterX86::EDX),
            esp: r(RegisterX86::ESP),
            st0,
            fpsw: r(RegisterX86::FPSW) as u16,
            xmm0,
            memory,
        };
        self.restore();
        Ok(run)
    }
}

#[cfg(test)]
pub(crate) mod fixture {
    //! A hand-assembled raw image at 0x00401000 with the routines the tests run.
    use super::*;

    pub const BASE: u32 = 0x0040_0000;
    pub const ADD: u32 = 0x0040_1000;
    pub const FMUL: u32 = 0x0040_1020;
    pub const WRITE: u32 = 0x0040_1040;
    pub const FAULT: u32 = 0x0040_1060;
    pub const LEAVE: u32 = 0x0040_1080;
    pub const STDCALL: u32 = 0x0040_10A0;
    pub const LOOP: u32 = 0x0040_10C0;
    pub const READ_GLOBAL: u32 = 0x0040_10E0;
    pub const DOUBLE_ST0: u32 = 0x0040_1100;
    pub const STALE: u32 = 0x0040_1120;
    pub const FISTP: u32 = 0x0040_1140;
    pub const CVTSS2SI: u32 = 0x0040_1160;
    pub const GLOBAL: u32 = 0x0040_2000;

    pub fn image() -> MappedImage {
        let mut b = vec![0u8; 0x3000];
        let mut put = |at: u32, code: &[u8]| {
            let o = (at - BASE) as usize;
            b[o..o + code.len()].copy_from_slice(code);
        };
        // int add(int a, int b): mov eax,[esp+4]; add eax,[esp+8]; ret
        put(ADD, &[0x8B, 0x44, 0x24, 0x04, 0x03, 0x44, 0x24, 0x08, 0xC3]);
        // float mul3(float a, float b): fld dword [esp+4]; fmul dword [esp+8]; fmul dword [0x00402000]; ret
        put(FMUL, &[0xD9, 0x44, 0x24, 0x04, 0xD8, 0x4C, 0x24, 0x08, 0xD8, 0x0D, 0x00, 0x20, 0x40, 0x00, 0xC3]);
        // void store(int *out, int v): mov eax,[esp+4]; mov ecx,[esp+8]; mov [eax],ecx; mov [0x00402004],ecx; ret
        put(WRITE, &[0x8B, 0x44, 0x24, 0x04, 0x8B, 0x4C, 0x24, 0x08, 0x89, 0x08, 0x89, 0x0D, 0x04, 0x20, 0x40, 0x00, 0xC3]);
        // read through a pointer: mov eax,[esp+4]; mov eax,[eax]; ret
        put(FAULT, &[0x8B, 0x44, 0x24, 0x04, 0x8B, 0x00, 0xC3]);
        // call [0x00402010]; ret   (the slot holds an address outside the image)
        put(LEAVE, &[0xFF, 0x15, 0x10, 0x20, 0x40, 0x00, 0xC3]);
        // stdcall int f(int a, int b): mov eax,[esp+4]; sub eax,[esp+8]; ret 8
        put(STDCALL, &[0x8B, 0x44, 0x24, 0x04, 0x2B, 0x44, 0x24, 0x08, 0xC2, 0x08, 0x00]);
        // jmp $
        put(LOOP, &[0xEB, 0xFE]);
        // mov eax,[0x00402008]; ret
        put(READ_GLOBAL, &[0xA1, 0x08, 0x20, 0x40, 0x00, 0xC3]);
        // fadd st0,st0; ret   (the value arrives on the x87 stack)
        put(DOUBLE_ST0, &[0xD8, 0xC0, 0xC3]);
        // mov eax,[esp-8]; mov dword [esp-8],0x1234; ret   (a local the next call must not see)
        put(STALE, &[0x8B, 0x44, 0x24, 0xF8, 0xC7, 0x44, 0x24, 0xF8, 0x34, 0x12, 0x00, 0x00, 0xC3]);
        // fld dword [esp+4]; fistp dword [esp+4]; mov eax,[esp+4]; ret   (rounds by the control word's RC)
        put(FISTP, &[0xD9, 0x44, 0x24, 0x04, 0xDB, 0x5C, 0x24, 0x04, 0x8B, 0x44, 0x24, 0x04, 0xC3]);
        // cvtss2si eax,[esp+4]; ret   (rounds by MXCSR's RC)
        put(CVTSS2SI, &[0xF3, 0x0F, 0x2D, 0x44, 0x24, 0x04, 0xC3]);
        put(GLOBAL, &0.1f32.to_le_bytes());
        put(GLOBAL + 0x10, &0x7777_0000u32.to_le_bytes());
        let mut image = MappedImage::raw(BASE, &b);
        image.imports.push((0x7777_0000, "kernel32.dll!Sleep".to_string()));
        image
    }

    pub fn setup(entry: u32, stack: &[u32]) -> Setup {
        Setup {
            entry,
            regs: Vec::new(),
            stack: stack.iter().flat_map(|w| w.to_le_bytes()).collect(),
            buffers: Vec::new(),
            control_word: 0x027F,
            max_steps: 10_000,
            watch: Vec::new(),
            pokes: Vec::new(),
            st0: None,
            xmm: Vec::new(),
            mxcsr: 0x1F80,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::*;
    use super::*;

    #[test]
    fn integers_add_and_the_stack_pointer_shows_a_cdecl_return() {
        let mut m = Machine::new(&image()).unwrap();
        let r = m.run(&setup(ADD, &[40, 2])).unwrap();
        assert_eq!(r.stop, Stop::Returned);
        assert_eq!(r.eax, 42);
        assert_eq!(r.esp, STACK_TOP + 4);
    }

    #[test]
    fn the_control_word_changes_the_low_bits_of_an_x87_product() {
        let mut m = Machine::new(&image()).unwrap();
        let args = [1.2345679f32.to_bits(), 3.3333333f32.to_bits()];
        let mut st = Vec::new();
        for cw in [0x027Fu16, 0x037F, 0x007F] {
            let mut s = setup(FMUL, &args);
            s.control_word = cw;
            let r = m.run(&s).unwrap();
            assert_eq!(r.stop, Stop::Returned);
            st.push(r.st0);
        }
        assert_ne!(st[0], st[1], "53-bit and 64-bit precision give different st0");
        assert_ne!(st[0], st[2], "53-bit and 24-bit precision give different st0");
    }

    #[test]
    fn a_pointer_argument_is_written_and_a_global_write_is_undone() {
        let mut m = Machine::new(&image()).unwrap();
        let mut s = setup(WRITE, &[POOL_BASE, 0xCAFE_F00D]);
        s.buffers.push((POOL_BASE, vec![0; 4]));
        s.watch.push((POOL_BASE, 4));
        s.watch.push((GLOBAL + 4, 4));
        let r = m.run(&s).unwrap();
        assert_eq!(r.stop, Stop::Returned);
        assert_eq!(r.memory[0], 0xCAFE_F00Du32.to_le_bytes());
        assert_eq!(r.memory[1], 0xCAFE_F00Du32.to_le_bytes());
        // the next case sees the global as the image holds it
        let mut s = setup(WRITE, &[POOL_BASE, 1]);
        s.buffers.push((POOL_BASE, vec![0; 4]));
        s.watch.push((GLOBAL + 4, 4));
        let first = m.run(&s).unwrap();
        assert_eq!(first.memory[0], 1u32.to_le_bytes());
        let probe = m.run(&setup(ADD, &[0, 0])).unwrap();
        assert_eq!(probe.stop, Stop::Returned);
        let mut w = setup(ADD, &[0, 0]);
        w.watch.push((GLOBAL + 4, 4));
        assert_eq!(m.run(&w).unwrap().memory[0], [0, 0, 0, 0]);
    }

    #[test]
    fn a_read_through_an_unmapped_pointer_faults_with_the_address_and_instruction() {
        let mut m = Machine::new(&image()).unwrap();
        let r = m.run(&setup(FAULT, &[0x1234_5678])).unwrap();
        match r.stop {
            Stop::Fault(t) => {
                assert!(t.contains("0x12345678"), "{t}");
                assert!(t.contains("mov eax,[eax]"), "{t}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_read_outside_the_declared_buffer_is_a_fault() {
        let mut m = Machine::new(&image()).unwrap();
        let mut s = setup(FAULT, &[POOL_BASE + 8]);
        s.buffers.push((POOL_BASE, vec![0; 4]));
        match m.run(&s).unwrap().stop {
            Stop::Fault(t) => assert!(t.contains("outside the argument buffers"), "{t}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_call_through_an_import_leaves_the_image_and_names_it() {
        let mut m = Machine::new(&image()).unwrap();
        let r = m.run(&setup(LEAVE, &[])).unwrap();
        match r.stop {
            Stop::Left { target, import, from } => {
                assert_eq!(target, 0x7777_0000);
                assert_eq!(import.as_deref(), Some("kernel32.dll!Sleep"));
                assert!(from == LEAVE || from == target, "from {from:#x}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_stdcall_return_pops_its_arguments() {
        let mut m = Machine::new(&image()).unwrap();
        let r = m.run(&setup(STDCALL, &[50, 8])).unwrap();
        assert_eq!(r.stop, Stop::Returned);
        assert_eq!(r.eax, 42);
        assert_eq!(r.esp, STACK_TOP + 4 + 8);
    }

    #[test]
    fn the_rounding_control_bits_change_a_conversion_on_both_units() {
        let mut m = Machine::new(&image()).unwrap();
        let arg = [2.7f32.to_bits()];
        let mut x87 = Vec::new();
        for cw in [0x027Fu16, 0x0E7F] {
            let mut s = setup(FISTP, &arg);
            s.control_word = cw;
            x87.push(m.run(&s).unwrap().eax);
        }
        assert_eq!(x87, [3, 2], "x87 round to nearest, then chop");
        let mut sse = Vec::new();
        for mxcsr in [0x1F80u32, 0x7F80] {
            let mut s = setup(CVTSS2SI, &arg);
            s.mxcsr = mxcsr;
            sse.push(m.run(&s).unwrap().eax);
        }
        assert_eq!(sse, [3, 2], "SSE round to nearest, then chop");
    }

    #[test]
    fn a_local_left_below_the_stack_pointer_is_not_seen_by_the_next_case() {
        let mut m = Machine::new(&image()).unwrap();
        let first = m.run(&setup(STALE, &[])).unwrap();
        let second = m.run(&setup(STALE, &[])).unwrap();
        assert_eq!((first.eax, second.eax), (0, 0));
    }

    #[test]
    fn a_loop_runs_out_of_instructions() {
        let mut m = Machine::new(&image()).unwrap();
        let mut s = setup(LOOP, &[]);
        s.max_steps = 100;
        assert_eq!(m.run(&s).unwrap().stop, Stop::Limit);
    }
}
