//! The emulator behind `fn-vectors`: the exe's image mapped once in Unicorn, then one function run per
//! call with registers, stack, argument buffers and the x87 control word set, and what it did reported.
//!
//! Memory of a case: the image at its base (a write is undone after the case, so one machine runs
//! every case), the stack at `STACK_BASE`, the argument buffers in the pool at `POOL_BASE` (an access
//! inside the pool but outside the case's buffers is a fault), and nothing else — an access to any other
//! address is a fault, a fetch from one is the function leaving the image. Registers the case does not set
//! hold sentinels that point at unmapped memory, so a read through one names the register in the address.
//!
//! [`Machine::configure`] adds a spec's services ([`crate::fn_services`]): a `ret` stub and a hook where a modelled
//! import or allocator entry is called, a thread block with `fs` on it, library pages and SecuROM slot bodies from a
//! dump, each undone by [`Machine::unconfigure`]. [`Machine::enable_marks`] hooks every instruction to mark the three
//! cases where Unicorn is not a processor (the marks are in every row's [`Run`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use iced_x86::{Decoder, DecoderOptions, Formatter, IntelFormatter};
use unicorn_engine::{Arch, HookType, MemType, Mode, Prot, RegisterX86, UcHookId, Unicorn};

use crate::fn_services::{self, Active, Mark, MarkKind, SvcHost, Watch};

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
    /// `(address of the IAT slot, "dll!name")` for every import the PE names.
    pub slots: Vec<(u32, String)>,
    /// The SecuROM section's `[begin, end)`, where one exists.
    pub securom: Option<(u32, u32)>,
}

impl MappedImage {
    /// A raw image: `bytes` at `base`, as a capture's `image.bin` holds the process.
    pub fn raw(base: u32, bytes: &[u8]) -> MappedImage {
        MappedImage { runs: vec![(base, bytes.to_vec())], imports: Vec::new(), slots: Vec::new(), securom: None }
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
        let (imports, slots) = read_imports(&image);
        let securom = (0..image.pe.sections.len()).find(|i| image.pe.sections[*i].name.trim_end_matches('\0') == ".securom").map(|i| {
            let r = image.section_extent(i);
            (base + r.start, base + r.end)
        });
        Ok(MappedImage { runs, imports, slots, securom })
    }

    /// `n` bytes at `va`, when one mapped run holds them all.
    pub fn bytes(&self, va: u32, n: usize) -> Option<Vec<u8>> {
        self.runs.iter().find_map(|(at, b)| b.get(va.checked_sub(*at)? as usize..)?.get(..n).map(<[u8]>::to_vec))
    }

    pub fn end(&self) -> u32 {
        self.runs.iter().map(|(va, b)| va + b.len() as u32).max().unwrap_or(0)
    }

    pub fn begin(&self) -> u32 {
        self.runs.iter().map(|(va, _)| *va).min().unwrap_or(0)
    }
}

/// `(address, "dll!name")` pairs: an import's value or its slot.
type Named = Vec<(u32, String)>;

fn read_imports(image: &mercs2_exemap::image::Image) -> (Named, Named) {
    let Ok((dir, size)) = image.pe.data_dir(1) else { return (Vec::new(), Vec::new()) };
    if dir == 0 || size == 0 {
        return (Vec::new(), Vec::new());
    }
    let image_base = image.pe.image_base;
    let mut slots = Vec::new();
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
            slots.push((image_base + ft + 4 * i, format!("{dll}!{label}")));
            out.push((value, format!("{dll}!{label}")));
        }
        d += 20;
    }
    (out, slots)
}

/// The first write to a page in a case keeps the page, so the case can be undone (guest writes come here from the write hooks
/// over every page that outlives a case; a model's writes go through [`fn_services::keep_pages`] too).
fn track_dirty(uc: &mut Unicorn<State>, address: u64, size: usize) {
    fn_services::keep_pages(uc, address, size);
}

/// A hook that ends the case, named, on any data read or write that overlaps `[begin, begin+len)`: code the harness placed
/// (a stub page, or the bytes of a stub that replaces the exe's own) is not memory the function may look at or change. A write
/// keeps the page first, so the stub is whole again for the next case.
fn guard_data(emu: &mut Unicorn<'static, State>, begin: u64, len: u64, what: &'static str) -> Result<UcHookId, String> {
    let end = begin + len;
    let from = if len < PAGE { begin.saturating_sub(15) } else { begin };
    emu.add_mem_hook(HookType::MEM_READ | HookType::MEM_WRITE, from, end - 1, move |uc, kind, address, size, _| {
        if address + size as u64 <= begin || address >= end || uc.get_data().stop.is_some() {
            return true;
        }
        let write = kind == MemType::WRITE;
        if write {
            track_dirty(uc, address, size);
        }
        let eip = uc.reg_read(RegisterX86::EIP).unwrap_or(0);
        let text = format!("data {} of {size}B at 0x{address:08X}, by 0x{eip:08X}: {}: {what}; only execution at a stub's registered address is admitted", if write { "write" } else { "read" }, insn_text(uc, eip));
        uc.get_data_mut().stop = Some(Stop::Fault(text));
        let _ = uc.emu_stop();
        true
    })
    .map_err(fail("guard stub bytes"))
}

/// A write hook that keeps pages, over `[begin, end]`.
fn guard_range(emu: &mut Unicorn<'static, State>, begin: u64, end: u64, what: &'static str) -> Result<UcHookId, String> {
    emu.add_mem_hook(HookType::MEM_WRITE, begin, end, |uc, _kind, address, size, _| {
        track_dirty(uc, address, size);
        true
    })
    .map_err(fail(what))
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
    /// Thread-block words the spec names by buffer, resolved to this case's addresses: `(table, index, value)`.
    pub thread_words: Vec<(fn_services::ThreadTable, u32, u32)>,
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
    /// What the case ran through (models, thread-block words, allocator blocks, slots), sorted.
    pub via: Vec<String>,
    /// Where the emulator differs from a processor in this case.
    pub marks: Vec<Mark>,
    /// The calls the recording stubs received, in call order.
    pub calls: Vec<fn_services::Call>,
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
    extra_imports: Vec<(u32, String)>,
    svc: Option<Box<Active>>,
    image_span: (u32, u32),
    watch: HashMap<u32, Watch>,
    marks_on: bool,
    marks: Vec<Mark>,
    /// A mark the last watched instruction earns or not by what it left, read before the next one runs.
    pending: Option<fn_services::Pending>,
}

impl State {
    fn mark(&mut self, (kind, at): (MarkKind, u32)) {
        let m = Mark { kind, at };
        if !self.marks.contains(&m) {
            self.marks.push(m);
        }
    }
}

impl SvcHost for State {
    fn dirty(&mut self) -> &mut BTreeMap<u64, Vec<u8>> {
        &mut self.dirty
    }
    fn svc(&mut self) -> &mut Option<Box<Active>> {
        &mut self.svc
    }
    fn svc_ref(&self) -> &Option<Box<Active>> {
        &self.svc
    }
    fn raise(&mut self, text: String) {
        if self.stop.is_none() {
            self.stop = Some(Stop::Fault(text));
        }
    }
    fn image_span(&self) -> (u32, u32) {
        self.image_span
    }
}

/// One byte range a configuration changed, to be put back when the configuration is dropped.
struct Undo {
    addr: u64,
    original: Vec<u8>,
}

pub struct Machine {
    emu: Unicorn<'static, State>,
    hooks: Vec<UcHookId>,
    mapped: Vec<(u64, u64)>,
    undo: Vec<Undo>,
    marks_hook: bool,
    base_imports: Vec<(u32, String)>,
    slots: Vec<(u32, String)>,
    securom: Option<(u32, u32)>,
    fs_loaded: bool,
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
        let state = State { stop: None, dirty: BTreeMap::new(), buffers: Vec::new(), imports: image.imports.clone(), trace: None, extra_imports: Vec::new(), svc: None, image_span: (begin as u32, end as u32), watch: HashMap::new(), marks_on: false, marks: Vec::new(), pending: None };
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
                    let st = uc.get_data();
                    let import = st.imports.iter().chain(st.extra_imports.iter()).find(|(v, _)| *v == target).map(|(_, n)| n.clone());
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
            track_dirty(uc, address, size);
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
        Ok(Machine { emu, hooks: Vec::new(), mapped: Vec::new(), undo: Vec::new(), marks_hook: false, base_imports: image.imports.clone(), slots: image.slots.clone(), securom: image.securom, fs_loaded: false })
    }

    /// The image's import table as the file holds it: `(slot address, value in the slot, "dll!name")`.
    pub fn import_table(&self) -> Vec<(u32, u32, String)> {
        self.slots.iter().zip(self.base_imports.iter()).map(|((slot, n), (v, _))| (*slot, *v, n.clone())).collect()
    }

    /// `n` bytes of the exe's image at `addr` as the machine holds them (none when they are not all inside the image). Read
    /// before a spec's services are configured: configuring puts stubs over the image's code.
    pub fn image_bytes(&self, addr: u32, n: usize) -> Option<Vec<u8>> {
        let (begin, end) = self.emu.get_data().image_span;
        if addr < begin || addr as u64 + n as u64 > end as u64 {
            return None;
        }
        self.emu.mem_read_as_vec(addr as u64, n).ok()
    }

    /// The SecuROM section `[begin, end)` of the image, when it has one.
    pub fn securom(&self) -> Option<(u32, u32)> {
        self.securom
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

    fn is_mapped(&self, addr: u64) -> bool {
        self.emu.mem_regions().map(|rs| rs.iter().any(|r| addr >= r.begin && addr <= r.end)).unwrap_or(false)
    }

    /// Map `[addr, addr+len)` rounded to pages; pages already mapped are left alone.
    fn map_range(&mut self, addr: u64, len: u64) -> Result<(), String> {
        let mut page = addr & !(PAGE - 1);
        let end = (addr + len + PAGE - 1) & !(PAGE - 1);
        while page < end {
            if !self.is_mapped(page) {
                self.emu.mem_map(page, PAGE, Prot::ALL).map_err(fail("map a service page"))?;
                self.mapped.push((page, PAGE));
            }
            page += PAGE;
        }
        Ok(())
    }

    /// Write `bytes` at `addr`, remembering what was there so [`Machine::unconfigure`] can put it back.
    fn write_undoable(&mut self, addr: u64, bytes: &[u8]) -> Result<(), String> {
        let original = self.emu.mem_read_as_vec(addr, bytes.len()).map_err(fail("read before a service write"))?;
        self.undo.push(Undo { addr, original });
        self.emu.mem_write(addr, bytes).map_err(fail("service write"))
    }

    /// Drop the current services: hooks, pages, bytes.
    pub fn unconfigure(&mut self) {
        // decoded instructions of the marks hook belong to the bytes that were mapped
        self.emu.get_data_mut().watch.clear();
        for h in std::mem::take(&mut self.hooks) {
            let _ = self.emu.remove_hook(h);
        }
        for u in std::mem::take(&mut self.undo).into_iter().rev() {
            let _ = self.emu.mem_write(u.addr, &u.original);
        }
        for (a, n) in std::mem::take(&mut self.mapped) {
            let _ = self.emu.mem_unmap(a, n);
        }
        if std::mem::take(&mut self.fs_loaded) {
            let _ = self.emu.reg_write(RegisterX86::FS, 0);
        }
        let base = self.base_imports.clone();
        let st = self.emu.get_data_mut();
        let slots = st.svc.take().and_then(|a| a.slots);
        let (slot_undo, slot_maps) = slots.map(|s| (s.undo, s.maps)).unwrap_or_default();
        for (addr, original) in slot_undo.into_iter().rev() {
            let _ = self.emu.mem_write(addr as u64, &original);
        }
        for (a, n) in slot_maps {
            let _ = self.emu.mem_unmap(a, n);
        }
        let st = self.emu.get_data_mut();
        st.imports = base;
        st.extra_imports.clear();
    }

    /// Install the services of a spec (see [`crate::fn_services`]), replacing the previous ones. `None` removes them.
    pub fn configure(&mut self, services: Option<fn_services::Services>) -> Result<(), String> {
        self.unconfigure();
        let Some(mut s) = services else { return Ok(()) };
        // libraries: their pages, tracked for undo per case like the image
        for lib in &s.libs {
            for (va, bytes) in &lib.runs {
                self.map_range(*va as u64, bytes.len() as u64)?;
                self.emu.mem_write(*va as u64, bytes).map_err(fail("load a library"))?;
            }
            // every page the module holds, not only `base..base+size`: a write anywhere on a mapped page is undone with the case
            for (va, bytes) in &lib.runs {
                let end = *va as u64 + (bytes.len() as u64).next_multiple_of(PAGE) - 1;
                let id = guard_range(&mut self.emu, *va as u64, end, "hook library writes")?;
                self.hooks.push(id);
            }
            s.active.lib_ranges.push((lib.base, lib.base + lib.size));
            for (va, name) in &lib.entries {
                s.active.lib_entries.insert(*va, name.clone());
            }
            for (va, name) in &lib.imports {
                self.emu.get_data_mut().extra_imports.push((*va, name.clone()));
            }
        }
        for (slot, value) in &s.iat_pokes {
            self.write_undoable(*slot as u64, &value.to_le_bytes())?;
        }
        self.emu.get_data_mut().extra_imports.extend(s.extra_imports.iter().cloned());
        if s.replace_imports {
            self.emu.get_data_mut().imports.clear();
        }
        // ranges of the dump at their original addresses: pages the harness or a library already holds are never shared
        for m in &s.dump_maps {
            for (va, bytes) in &m.runs {
                let mut page = *va as u64;
                while page < *va as u64 + bytes.len() as u64 {
                    if self.is_mapped(page) {
                        return Err(format!("dump range {}: page 0x{page:08X} is already mapped (the image, a library or the harness)", m.name));
                    }
                    page += PAGE;
                }
                self.emu.mem_map(*va as u64, (bytes.len() as u64).next_multiple_of(PAGE), Prot::ALL).map_err(fail("map a dump range"))?;
                self.mapped.push((*va as u64, (bytes.len() as u64).next_multiple_of(PAGE)));
                self.emu.mem_write(*va as u64, bytes).map_err(fail("load a dump range"))?;
                // the whole mapped extent, not the declared `[address, address+size)`: the pages are mapped whole, and a write
                // anywhere on one is undone with the case
                let end = *va as u64 + (bytes.len() as u64).next_multiple_of(PAGE) - 1;
                let id = guard_range(&mut self.emu, *va as u64, end, "hook dump range writes")?;
                self.hooks.push(id);
            }
        }
        // the thread block, its segment and the GDT behind it
        if s.active.has_thread {
            self.map_range(fn_services::TEB_BASE as u64, 0x3000)?;
            self.map_range(fn_services::GDT_BASE as u64, PAGE)?;
            // entry 1 (selector 0x08): the thread block, 4 KiB, byte granular; entry 2 (0x10): flat 32-bit data
            let mut gdt = vec![0u8; 24];
            let base = fn_services::TEB_BASE;
            gdt[8..10].copy_from_slice(&0x0FFFu16.to_le_bytes());
            gdt[10..12].copy_from_slice(&(base as u16).to_le_bytes());
            gdt[12] = (base >> 16) as u8;
            gdt[13] = 0x93;
            gdt[14] = 0x00;
            gdt[15] = (base >> 24) as u8;
            gdt[16..18].copy_from_slice(&0xFFFFu16.to_le_bytes());
            gdt[21] = 0x93;
            gdt[22] = 0xCF;
            self.emu.mem_write(fn_services::GDT_BASE as u64, &gdt).map_err(fail("write the GDT"))?;
            let id = guard_range(&mut self.emu, fn_services::GDT_BASE as u64, fn_services::GDT_BASE as u64 + PAGE - 1, "hook GDT writes")?;
            self.hooks.push(id);
            let mut mmr = vec![0u8; 24];
            mmr[8..16].copy_from_slice(&(fn_services::GDT_BASE as u64).to_le_bytes());
            mmr[16..20].copy_from_slice(&23u32.to_le_bytes());
            self.emu.reg_write_long(RegisterX86::GDTR, &mmr).map_err(fail("set the GDT register"))?;
            self.emu.reg_write(RegisterX86::FS, 0x08).map_err(fail("load fs"))?;
            // loading a selector leaves the stack segment 16-bit in this emulator: put the flat 32-bit one back
            self.emu.reg_write(RegisterX86::SS, 0x10).map_err(fail("reload ss"))?;
            self.fs_loaded = true;
            let id = self.emu.add_mem_hook(HookType::MEM_READ, fn_services::TEB_BASE as u64, fn_services::TEB_BASE as u64 + 0x2FFF, |uc, _k, address, size, _| {
                let off = address as u32 - fn_services::TEB_BASE;
                let what = if off >= 0x1000 { format!("tls_array[{}]", (off - 0x1000) / 4) } else if (0xE10..0xF10).contains(&off) { format!("teb.tls_slot[{}]", (off - 0xE10) / 4) } else { format!("teb+0x{off:x}") };
                if let Some(a) = uc.get_data_mut().svc.as_mut() {
                    a.note(format!("read {what} ({size}B)"));
                }
                true
            });
            self.hooks.push(id.map_err(fail("hook the thread block"))?);
        }
        if s.active.bump {
            self.map_range(fn_services::HEAP_BASE as u64, fn_services::HEAP_SIZE as u64)?;
            let id = self.emu.add_mem_hook(
                HookType::MEM_READ | HookType::MEM_WRITE,
                fn_services::HEAP_BASE as u64,
                (fn_services::HEAP_BASE + fn_services::HEAP_SIZE - 1) as u64,
                |uc, kind, address, size, _| {
                    let ok = uc.get_data().svc.as_ref().is_some_and(|a| a.blocks.iter().any(|b| b.live && address >= b.addr as u64 && address + size as u64 <= b.addr as u64 + b.size as u64));
                    if !ok && uc.get_data().stop.is_none() {
                        let eip = uc.reg_read(RegisterX86::EIP).unwrap_or(0);
                        let what = if kind == MemType::WRITE { "write" } else { "read" };
                        let text = format!("{what} {size}B outside the allocator's live blocks at 0x{address:08X}, by 0x{eip:08X}: {}", insn_text(uc, eip));
                        uc.get_data_mut().stop = Some(Stop::Fault(text));
                        let _ = uc.emu_stop();
                    }
                    true
                },
            );
            self.hooks.push(id.map_err(fail("hook the allocator pool"))?);
        }
        // stubs: a `ret` where the call lands, the model runs in a hook before it
        // A stub page is filled with `int3` and guarded by a code hook over the whole page: execution may enter it only at
        // a registered stub's own address. Any other address (an import with no model that shares the page, a byte inside
        // a stub, a slide through the fill) ends the case at once, `left` with the import's name or a named fault, before
        // that instruction runs.
        let mut stub_pages: BTreeSet<u64> = BTreeSet::new();
        for (va, code, kind) in std::mem::take(&mut s.stubs) {
            let (first, last) = (va as u64 & !(PAGE - 1), (va as u64 + code.len() as u64 - 1) & !(PAGE - 1));
            let mut page = first;
            while page <= last {
                if !self.is_mapped(page) {
                    self.emu.mem_map(page, PAGE, Prot::ALL).map_err(fail("map a stub page"))?;
                    self.mapped.push((page, PAGE));
                    self.emu.mem_write(page, &vec![0xCCu8; PAGE as usize]).map_err(fail("fill a stub page"))?;
                    stub_pages.insert(page);
                }
                page += PAGE;
            }
            if self.is_mapped(va as u64) && !stub_pages.contains(&first) {
                self.write_undoable(va as u64, &code)?;
                // the bytes the stub replaces are not the exe's: a data access to them ends the case
                let id = guard_data(&mut self.emu, va as u64, code.len() as u64, "the bytes a stub replaces in mapped memory")?;
                self.hooks.push(id);
            } else {
                self.emu.mem_write(va as u64, &code).map_err(fail("write a stub"))?;
            }
            let id = match kind {
                fn_services::StubKind::Model => self.emu.add_code_hook(va as u64, va as u64, |uc, address, _| fn_services::run_model(uc, address as u32)),
                fn_services::StubKind::Alloc => self.emu.add_code_hook(va as u64, va as u64, |uc, address, _| fn_services::run_alloc(uc, address as u32)),
                fn_services::StubKind::Recorder => {
                    if code.len() > 1 {
                        // execution enters a stub only at its own address: the bytes after it are not code to run
                        let inner = self.emu.add_code_hook(va as u64 + 1, va as u64 + code.len() as u64 - 1, |uc, address, _| {
                            if uc.get_data().stop.is_none() {
                                uc.get_data_mut().stop = Some(Stop::Fault(format!("execution entered 0x{address:08X}, inside a recording stub, at an address that is not the stub's own")));
                                let _ = uc.emu_stop();
                            }
                        });
                        self.hooks.push(inner.map_err(fail("guard a recording stub"))?);
                    }
                    self.emu.add_code_hook(va as u64, va as u64, |uc, address, _| fn_services::run_recorder(uc, address as u32))
                }
            };
            self.hooks.push(id.map_err(fail("hook a stub"))?);
        }
        for page in stub_pages {
            // only execution at a registered stub address is admitted: the page is filled with `int3`, so a data read would
            // return 0xCCCCCCCC as if the exe held it, and a data write would change the stub
            let id = guard_data(&mut self.emu, page, PAGE, "a stub page: code the harness placed, not memory of the exe")?;
            self.hooks.push(id);
            let id = self.emu.add_code_hook(page, page + PAGE - 1, |uc, address, _| {
                let at = address as u32;
                let registered = uc.get_data().svc.as_ref().is_some_and(|a| a.models.contains_key(&at) || a.entries.contains_key(&at) || a.recorders.contains_key(&at));
                if registered || uc.get_data().stop.is_some() {
                    return;
                }
                let st = uc.get_data();
                let import = st.imports.iter().chain(st.extra_imports.iter()).find(|(v, _)| *v == at).map(|(_, n)| n.clone());
                let stop = match import {
                    Some(name) => Stop::Left { target: at, import: Some(name), from: at },
                    None => Stop::Fault(format!("execution entered 0x{at:08X}, a page of import stubs, at an address that is not a stub's own")),
                };
                uc.get_data_mut().stop = Some(stop);
                let _ = uc.emu_stop();
            });
            self.hooks.push(id.map_err(fail("guard a stub page"))?);
        }
        if !s.active.lib_entries.is_empty() {
            for (b, e) in s.active.lib_ranges.clone() {
                let id = self.emu.add_code_hook(b as u64, e as u64, |uc, address, _| {
                    if let Some(a) = uc.get_data_mut().svc.as_mut() {
                        if let Some(n) = a.lib_entries.get(&(address as u32)).cloned() {
                            a.use_model(&n);
                        }
                    }
                });
                self.hooks.push(id.map_err(fail("hook a library"))?);
            }
        }
        if let Some(region) = s.slot_region {
            let id = self.emu.add_mem_hook(HookType::MEM_READ, region.0 as u64, region.1 as u64 - 1, |uc, _k, address, size, _| {
                crate::fn_slots::on_read(uc, address as u32, size);
                true
            });
            self.hooks.push(id.map_err(fail("hook the slots"))?);
        }
        self.emu.get_data_mut().svc = Some(Box::new(s.active));
        self.enable_marks()?;
        Ok(())
    }

    /// Mark the places where the emulator is not a processor (one hook, added once, on every configured run and
    /// on any run after [`Machine::enable_marks`]).
    pub fn enable_marks(&mut self) -> Result<(), String> {
        if self.marks_hook {
            return Ok(());
        }
        self.marks_hook = true;
        self.emu.get_data_mut().marks_on = true;
        self.emu
            .add_code_hook(1, 0, |uc, address, _| {
                let at = address as u32;
                // the instruction before this one has run: what it left decides its mark
                if let Some(p) = uc.get_data_mut().pending.take() {
                    if let Some(found) = p.resolve(uc) {
                        uc.get_data_mut().mark(found);
                    }
                }
                let w = match uc.get_data().watch.get(&at) {
                    Some(w) => w.clone(),
                    None => {
                        let w = fn_services::decode_watch(uc, at);
                        uc.get_data_mut().watch.insert(at, w.clone());
                        w
                    }
                };
                if matches!(w, Watch::None) {
                    return;
                }
                let (now, pending) = fn_services::check_marks(uc, at, &w);
                for found in now {
                    uc.get_data_mut().mark(found);
                }
                uc.get_data_mut().pending = pending;
            })
            .map_err(fail("hook the instructions for marks"))?;
        Ok(())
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
        emu.get_data_mut().marks.clear();
        // left over only by a case that stopped straight after a watched instruction, with no outputs
        emu.get_data_mut().pending = None;
        if !case.pokes.is_empty() {
            // a poke can change code; the decode cache of the marks hook is per bytes
            emu.get_data_mut().watch.clear();
        }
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
        emu.get_data_mut().buffers = ranges.clone();
        if emu.get_data().svc.is_some() {
            let mut spans = ranges;
            spans.push((STACK_BASE as u64, (STACK_BASE + STACK_SIZE) as u64));
            let mut teb = vec![0u8; 0x3000];
            if let Some(a) = emu.get_data_mut().svc.as_mut() {
                a.begin_case();
                spans.extend(a.map_spans.iter().copied());
                a.spans = spans;
                for (table, index, value) in &case.thread_words {
                    if *table == fn_services::ThreadTable::Fls {
                        if let Some(slot) = a.fls.get_mut(*index as usize) {
                            *slot = *value;
                        }
                    }
                }
                if a.has_thread {
                    teb[0x18..0x1C].copy_from_slice(&fn_services::TEB_BASE.to_le_bytes());
                    teb[0x2C..0x30].copy_from_slice(&fn_services::TLS_ARRAY.to_le_bytes());
                    for (i, v) in a.tls_slots.iter().enumerate() {
                        teb[0xE10 + 4 * i..0xE14 + 4 * i].copy_from_slice(&v.to_le_bytes());
                    }
                    for (o, v) in &a.teb_words {
                        teb[*o as usize..*o as usize + 4].copy_from_slice(&v.to_le_bytes());
                    }
                    for (i, v) in a.tls_array.iter().enumerate() {
                        teb[0x1000 + 4 * i..0x1004 + 4 * i].copy_from_slice(&v.to_le_bytes());
                    }
                    // the words the spec gave as buffer names: this case's buffer addresses
                    for (table, index, value) in &case.thread_words {
                        let at = match table {
                            fn_services::ThreadTable::TlsSlot => 0xE10 + 4 * *index as usize,
                            fn_services::ThreadTable::TlsArray => 0x1000 + 4 * *index as usize,
                            fn_services::ThreadTable::Teb => *index as usize,
                            fn_services::ThreadTable::Fls => continue,
                        };
                        teb[at..at + 4].copy_from_slice(&value.to_le_bytes());
                    }
                }
                let _ = &a;
            }
            if emu.get_data().svc.as_ref().is_some_and(|a| a.has_thread) {
                emu.mem_write(fn_services::TEB_BASE as u64, &teb).map_err(fail("write the thread block"))?;
            }
        }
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
            via: Vec::new(),
            marks: Vec::new(),
            calls: Vec::new(),
        };
        let mut run = run;
        if let Some(a) = self.emu.get_data_mut().svc.as_mut() {
            run.via = a.via();
            run.calls = a.calls.clone();
        }
        run.marks = std::mem::take(&mut self.emu.get_data_mut().marks);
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
    pub const CS_CALL: u32 = 0x0040_1180;
    pub const TLS_CALL: u32 = 0x0040_11A0;
    pub const FS_READ: u32 = 0x0040_11C0;
    pub const MEMSET_CALL: u32 = 0x0040_11E0;
    pub const FLD_LOAD: u32 = 0x0040_1200;
    pub const SSE_ADD: u32 = 0x0040_1220;
    pub const X87_ADD: u32 = 0x0040_1240;
    pub const ALLOC_CALL: u32 = 0x0040_1260;
    pub const ALLOC_FN: u32 = 0x0040_1300;
    pub const UNMODELLED_CALL: u32 = 0x0040_1320;
    pub const STUB_CALL: u32 = 0x0040_1340;
    pub const CALL_AUTO_STUB_INNER: u32 = 0x0040_1380;
    pub const CALL_IMAGE_STUB_INNER: u32 = 0x0040_13A0;
    pub const GROW_CALL: u32 = 0x0040_13C0;
    pub const INC_AT: u32 = 0x0040_13E0;
    pub const INTERLOCKED_CALL: u32 = 0x0040_1400;
    pub const READ_STUB_PAGE: u32 = 0x0040_1420;
    pub const WRITE_STUB_PAGE: u32 = 0x0040_1440;
    pub const FRAME_STUB_CALL: u32 = 0x0040_1460;
    pub const READ_IMAGE_STUB: u32 = 0x0040_1480;
    pub const CALL_AUTO_STUB: u32 = 0x0040_14A0;
    pub const STDCALL4: u32 = 0x0040_14C0;
    pub const GLOBAL: u32 = 0x0040_2000;
    /// The address `InterlockedIncrement` has in the fixture's import table, on a page of its own.
    pub const INTERLOCKED_AT: u32 = 0x7778_0000;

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
        // push 0x402100; call [0x402020] (EnterCriticalSection); ret
        put(CS_CALL, &[0x68, 0x00, 0x21, 0x40, 0x00, 0xFF, 0x15, 0x20, 0x20, 0x40, 0x00, 0xC3]);
        // push 3; call [0x402024] (TlsGetValue); ret
        put(TLS_CALL, &[0x6A, 0x03, 0xFF, 0x15, 0x24, 0x20, 0x40, 0x00, 0xC3]);
        // mov eax, fs:[0x18]; ret
        put(FS_READ, &[0x64, 0xA1, 0x18, 0x00, 0x00, 0x00, 0xC3]);
        // memset(p, 0xAB, 4): mov eax,[esp+4]; push 4; push 0xAB; push eax; call [0x402028]; add esp,12; ret
        put(MEMSET_CALL, &[0x8B, 0x44, 0x24, 0x04, 0x6A, 0x04, 0x68, 0xAB, 0x00, 0x00, 0x00, 0x50, 0xFF, 0x15, 0x28, 0x20, 0x40, 0x00, 0x83, 0xC4, 0x0C, 0xC3]);
        // fld dword [esp+4]; ret
        put(FLD_LOAD, &[0xD9, 0x44, 0x24, 0x04, 0xC3]);
        // movss xmm0,[esp+4]; addss xmm0,[esp+8]; ret
        put(SSE_ADD, &[0xF3, 0x0F, 0x10, 0x44, 0x24, 0x04, 0xF3, 0x0F, 0x58, 0x44, 0x24, 0x08, 0xC3]);
        // fld dword [esp+4]; fadd dword [esp+8]; ret
        put(X87_ADD, &[0xD9, 0x44, 0x24, 0x04, 0xD8, 0x44, 0x24, 0x08, 0xC3]);
        // push 16; call ALLOC_FN; add esp,4; mov dword [eax],0x11223344; mov eax,[eax]; ret
        put(ALLOC_CALL, &[0x6A, 0x10, 0xE8, 0x99, 0x00, 0x00, 0x00, 0x83, 0xC4, 0x04, 0xC7, 0x00, 0x44, 0x33, 0x22, 0x11, 0x8B, 0x00, 0xC3]);
        // xor eax,eax; ret   (the exe's allocator, which a bump allocator replaces)
        put(ALLOC_FN, &[0x33, 0xC0, 0xC3]);
        // call [0x0040202C] (an import with no model, on the page of the models' stubs); ret
        put(UNMODELLED_CALL, &[0xFF, 0x15, 0x2C, 0x20, 0x40, 0x00, 0xC3]);
        // f(obj): mov ecx,[esp+4]; mov edx,[ecx]; push 0x22; push ecx; call [edx+0x10]; ret   (a thiscall virtual call, callee pops 8)
        put(STUB_CALL, &[0x8B, 0x4C, 0x24, 0x04, 0x8B, 0x11, 0x6A, 0x22, 0x51, 0xFF, 0x52, 0x10, 0xC3]);
        // mov eax,0x0D200001 (one byte into the first auto stub); call eax; ret
        put(CALL_AUTO_STUB_INNER, &[0xB8, 0x01, 0x00, 0x20, 0x0D, 0xFF, 0xD0, 0xC3]);
        // mov eax,STDCALL4+1; call eax; ret
        put(CALL_IMAGE_STUB_INNER, &[0xB8, 0xC1, 0x14, 0x40, 0x00, 0xFF, 0xD0, 0xC3]);
        // stdcall f(a): mov eax,[esp+4]; ret 4
        put(STDCALL4, &[0x8B, 0x44, 0x24, 0x04, 0xC2, 0x04, 0x00]);
        // f(rec): mov eax,[esp+4]; push 4; push eax; call ALLOC_FN; add esp,8; ret
        put(GROW_CALL, &[0x8B, 0x44, 0x24, 0x04, 0x6A, 0x04, 0x50, 0xE8, 0x34, 0xFF, 0xFF, 0xFF, 0x83, 0xC4, 0x08, 0xC3]);
        // f(p): mov ecx,[esp+4]; inc dword [ecx]; mov eax,[ecx]; ret   (a guest write through a pointer)
        put(INC_AT, &[0x8B, 0x4C, 0x24, 0x04, 0xFF, 0x01, 0x8B, 0x01, 0xC3]);
        // f(p): push dword [esp+4]; call [0x00402030] (InterlockedIncrement); ret   (a write by a model; stdcall: the callee pops the argument)
        put(INTERLOCKED_CALL, &[0xFF, 0x74, 0x24, 0x04, 0xFF, 0x15, 0x30, 0x20, 0x40, 0x00, 0xC3]);
        // mov eax,[0x0D200804]; ret   (a data read of the page of the auto-placed stubs)
        put(READ_STUB_PAGE, &[0xA1, 0x04, 0x08, 0x20, 0x0D, 0xC3]);
        // mov dword [0x0D200000],0x90909090; ret   (a data write over the first auto-placed stub)
        put(WRITE_STUB_PAGE, &[0xC7, 0x05, 0x00, 0x00, 0x20, 0x0D, 0x90, 0x90, 0x90, 0x90, 0xC3]);
        // push ebp; mov ebp,esp; push 1; push 2; mov eax,0x0D200000; call eax; mov esp,ebp; pop ebp; ret   (a frame pointer hides what the callee popped)
        put(FRAME_STUB_CALL, &[0x55, 0x89, 0xE5, 0x6A, 0x01, 0x6A, 0x02, 0xB8, 0x00, 0x00, 0x20, 0x0D, 0xFF, 0xD0, 0x89, 0xEC, 0x5D, 0xC3]);
        // mov eax,[ALLOC_FN]; ret   (a data read of the bytes a stub placed in the image replaces)
        put(READ_IMAGE_STUB, &[0xA1, 0x00, 0x13, 0x40, 0x00, 0xC3]);
        // mov eax,0x0D200000; call eax; ret
        put(CALL_AUTO_STUB, &[0xB8, 0x00, 0x00, 0x20, 0x0D, 0xFF, 0xD0, 0xC3]);
        put(GLOBAL + 0x30, &INTERLOCKED_AT.to_le_bytes());
        put(GLOBAL + 0x2C, &0x7777_1040u32.to_le_bytes());
        put(GLOBAL, &0.1f32.to_le_bytes());
        put(GLOBAL + 0x10, &0x7777_0000u32.to_le_bytes());
        put(GLOBAL + 0x20, &0x7777_1000u32.to_le_bytes());
        put(GLOBAL + 0x24, &0x7777_1010u32.to_le_bytes());
        put(GLOBAL + 0x28, &0x7777_1020u32.to_le_bytes());
        let mut image = MappedImage::raw(BASE, &b);
        for (slot, value, name) in [
            (GLOBAL + 0x10, 0x7777_0000u32, "kernel32.dll!Sleep"),
            (GLOBAL + 0x20, 0x7777_1000, "KERNEL32.dll!EnterCriticalSection"),
            (GLOBAL + 0x24, 0x7777_1010, "KERNEL32.dll!TlsGetValue"),
            (GLOBAL + 0x28, 0x7777_1020, "MSVCR80.dll!memset"),
            (GLOBAL + 0x2C, 0x7777_1040, "KERNEL32.dll!GetCurrentProcess"),
            (GLOBAL + 0x30, INTERLOCKED_AT, "KERNEL32.dll!InterlockedIncrement"),
        ] {
            image.imports.push((value, name.to_string()));
            image.slots.push((slot, name.to_string()));
        }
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
            thread_words: Vec::new(),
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

    /// A machine whose spec asks for `keys`, with a hand-built range of "the dump" at `0x1C9D2000` (its declared part is
    /// `0x1C9D2020..+0x40`) and a hand-built library page at `0x6CD00000`; no dump file is needed.
    fn machine_with_pages(keys: &str) -> Machine {
        use crate::fn_services::{Ctx, ImageFacts, MapData, ServiceKeys};
        let mut m = Machine::new(&image()).unwrap();
        let keys: ServiceKeys = serde_norway::from_str(keys).unwrap();
        let table = m.import_table();
        let mut s = crate::fn_services::build(&keys, &ImageFacts { imports: &table, securom: None }, &Ctx { spec_dir: std::path::Path::new("."), dump: None }).unwrap().expect("services");
        s.dump_maps.push(MapData { name: "world".into(), address: 0x1C9D_2020, size: 0x40, runs: vec![(0x1C9D_2000, vec![0x11; 0x1000])] });
        s.active.map_spans.push((0x1C9D_2020, 0x1C9D_2060));
        s.libs.push(std::rc::Rc::new(crate::fn_libs::LoadedLib {
            name: "lib.dll".into(),
            base: 0x6CD0_0000,
            size: 0x2000,
            runs: vec![(0x6CD0_0000, vec![0x22; 0x2000])],
            missing_pages: 0,
            sha256: String::new(),
            source: String::new(),
            entries: Vec::new(),
            imports: Vec::new(),
        }));
        m.configure(Some(s)).unwrap();
        m
    }

    /// Run the same case `n` times on one machine and give each run's `eax`.
    fn same_case_twice(m: &mut Machine, entry: u32, arg: u32) -> Vec<u32> {
        (0..2)
            .map(|_| {
                let r = m.run(&setup(entry, &[arg])).unwrap();
                assert_eq!(r.stop, Stop::Returned, "{:?}", r.stop);
                r.eax
            })
            .collect()
    }

    #[test]
    fn a_guest_write_in_the_declared_part_of_a_dump_range_is_undone_for_the_next_case() {
        let mut m = machine_with_pages("thread: {}\n");
        assert_eq!(same_case_twice(&mut m, INC_AT, 0x1C9D_2040), [0x1111_1112; 2]);
    }

    #[test]
    fn a_guest_write_on_a_mapped_page_outside_the_declared_part_of_a_dump_range_is_undone_for_the_next_case() {
        let mut m = machine_with_pages("thread: {}\n");
        assert_eq!(same_case_twice(&mut m, INC_AT, 0x1C9D_2800), [0x1111_1112; 2], "after the declared range");
        assert_eq!(same_case_twice(&mut m, INC_AT, 0x1C9D_2010), [0x1111_1112; 2], "before the declared range");
    }

    #[test]
    fn a_guest_write_to_a_library_page_is_undone_for_the_next_case() {
        let mut m = machine_with_pages("thread: {}\n");
        assert_eq!(same_case_twice(&mut m, INC_AT, 0x6CD0_0100), [0x2222_2223; 2]);
    }

    #[test]
    fn a_models_write_to_a_dump_range_is_undone_for_the_next_case() {
        let mut m = machine_with_pages("imports: [InterlockedIncrement]\n");
        assert_eq!(same_case_twice(&mut m, INTERLOCKED_CALL, 0x1C9D_2040), [0x1111_1112; 2]);
        // a model reads and writes only the declared range: outside it the case ends, named, and the page is not touched
        let r = m.run(&setup(INTERLOCKED_CALL, &[0x1C9D_2800])).unwrap();
        assert!(matches!(&r.stop, Stop::Fault(t) if t.contains("outside the argument buffers")), "{:?}", r.stop);
        assert_eq!(same_case_twice(&mut m, INC_AT, 0x1C9D_2800), [0x1111_1112; 2]);
    }

    #[test]
    fn a_models_write_to_a_library_page_is_undone_for_the_next_case() {
        let mut m = machine_with_pages("imports: [InterlockedIncrement]\n");
        assert_eq!(same_case_twice(&mut m, INTERLOCKED_CALL, 0x6CD0_0100), [0x2222_2223; 2]);
    }

    #[test]
    fn a_models_write_to_the_cases_buffer_and_a_poke_do_not_survive_either() {
        let mut m = machine_with_pages("imports: [InterlockedIncrement]\n");
        let mut s = setup(INTERLOCKED_CALL, &[POOL_BASE]);
        s.buffers.push((POOL_BASE, vec![5, 0, 0, 0]));
        let first = m.run(&s).unwrap();
        let second = m.run(&s).unwrap();
        assert_eq!((first.eax, second.eax), (6, 6));
    }

    #[test]
    fn a_data_read_or_write_of_a_stub_page_ends_the_case_named_and_the_stub_is_intact_afterwards() {
        let mut m = machine_with_pages("stubs: [{name: m, convention: cdecl, args: [], returns: 7}]\n");
        match m.run(&setup(READ_STUB_PAGE, &[])).unwrap().stop {
            Stop::Fault(t) => assert!(t.contains("data read") && t.contains("0x0D200804") && t.contains("stub page"), "{t}"),
            other => panic!("a data read of a stub page returned or left: {other:?}"),
        }
        match m.run(&setup(WRITE_STUB_PAGE, &[])).unwrap().stop {
            Stop::Fault(t) => assert!(t.contains("data write") && t.contains("0x0D200000") && t.contains("stub page"), "{t}"),
            other => panic!("a data write of a stub page returned or left: {other:?}"),
        }
        let r = m.run(&setup(CALL_AUTO_STUB, &[])).unwrap();
        assert_eq!((r.stop, r.eax), (Stop::Returned, 7), "the write was undone: the stub still answers");
    }

    #[test]
    fn a_data_read_of_the_bytes_a_stub_replaced_in_the_image_ends_the_case_named() {
        let mut m = machine_with_pages(&format!("stubs: [{{name: m, at: 0x{ALLOC_FN:08x}, convention: cdecl, args: [], returns: 7}}]\n"));
        match m.run(&setup(READ_IMAGE_STUB, &[])).unwrap().stop {
            Stop::Fault(t) => assert!(t.contains("data read") && t.contains("stub"), "{t}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_loop_runs_out_of_instructions() {
        let mut m = Machine::new(&image()).unwrap();
        let mut s = setup(LOOP, &[]);
        s.max_steps = 100;
        assert_eq!(m.run(&s).unwrap().stop, Stop::Limit);
    }
}
