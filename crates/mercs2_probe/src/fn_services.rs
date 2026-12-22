//! What an emulated run may call: the imports the exe makes, the thread it runs on, the allocator, the
//! libraries the exe imports from, and the marks that say where the emulator is not a processor.
//!
//! A spec that names none of the keys below runs as it always did: a call through an import ends the row
//! `left` with the import's name, a read of `fs:` is a fault, and no line is added to the vectors file. The keys
//! are opt-in because a vectors file already in a port's tests has rows that end `left` at an import, and a test
//! asserts on them.
//!
//! # Spec keys
//!
//! ```yaml
//! imports: auto                      # every model below; or a list: [EnterCriticalSection, memset]
//! win32: {qpc: 1000, qpf: 10000000, thread_id: 1, tick: 0}   # the fixed values of the Windows models
//! thread:                            # the emulated thread block (a spec that has `imports` gets an empty one)
//!   tls_slots: {3: 0x0D102000}       #   TlsGetValue(3); the TEB's TlsSlots at +0xE10
//!   tls_array: {0: block}            #   fs:[0x2C] points at this array of module TLS blocks; `block` is 0x0D102000
//!   teb: {0x24: 0x1234}              #   any dword of the thread block page
//!   fls: {6: block}                  #   FlsGetValue(6); `fls_get_value` as a TLS slot value is the model's address
//! allocator:                         # the exe's allocator entry points replaced by a bump allocator
//!   kind: bump
//!   entries:
//!     - {at: 0x0084AC20, op: alloc, size: "stack:0"}        # size: where the size is: stack:N (dword N after the return address) or a register
//!     - {at: 0x0084ACD0, op: free, ptr: esi}
//!     - {at: 0x0088CF20, op: realloc, ptr: "stack:0", size: "stack:1", pops: 8}
//! libraries: [msvcr80.dll, d3dx9_36.dll]    # map these modules from the dump (`--dump <file>` or `dump:`)
//! slots: auto                        # SecuROM slots filled from the census and the dump
//! ```
//!
//! # Imports
//!
//! The exe calls Windows and the C runtime through its import address table. For one function run alone most
//! of those calls need no behaviour, and a few have behaviour a spec can pin:
//!
//! * `EnterCriticalSection`, `LeaveCriticalSection`, `InitializeCriticalSection`, `DeleteCriticalSection`,
//!   `TryEnterCriticalSection` (returns 1), `InitializeCriticalSectionAndSpinCount` (returns 1): nothing is
//!   locked, `eax` is 0 (1 where noted); the API leaves it unspecified.
//! * `QueryPerformanceCounter` writes `win32.qpc` (default `0x1000`) as the 64-bit counter on every call and
//!   returns 1; `QueryPerformanceFrequency` writes `win32.qpf` (default 10 000 000); `GetCurrentThreadId`
//!   returns `win32.thread_id` (default 1); `GetTickCount` returns `win32.tick` (default 0).
//! * `TlsGetValue` / `TlsSetValue` read and write the 64 slots of the thread block (`TEB+0xE10`); a slot a
//!   spec does not fill is 0.
//! * `GetLastError` / `SetLastError` read and write the thread block's `LastErrorValue` (`TEB+0x34`, 0 at the
//!   start of a case; `thread: {teb: {0x34: N}}` sets it).
//! * `FlsGetValue(i)` answers `thread.fls[i]` (0 if unset). It is not an import of the exe: the C runtime finds it by
//!   name and caches its address in a TLS slot, so a spec that runs the runtime's per-thread data (the `errno` path
//!   of `_CIsqrt` on a negative input) sets `thread: {tls_slots: {N: fls_get_value}, fls: {I: block}}` with `N` the
//!   runtime's `__getvalueindex` and `I` its `__flsindex`, both read from the dump.
//! * The C runtime's `memset`, `memcpy`, `memmove`, `strlen`, `strncpy` are exact models (their results are fixed
//!   by the C standard). `memcpy` and `strncpy` over overlapping ranges are undefined by the standard, so the
//!   model refuses them with a fault instead of choosing. A model reads and writes only the case's buffers, the
//!   stack, the allocator's live blocks and (reads) the image; any other byte is a fault.
//!
//! Anything else a function calls through an import ends the row `left` with the import's name, as before. A stub is
//! a `ret` at the import's exact address on a page of its own filled with `int3`, and every page of stubs is guarded
//! by a code hook: execution may enter it only at a registered stub's address. Any other address of the page (an
//! import with no model that lies on the same page, a byte inside a stub, a slide through the fill) ends the case
//! before that instruction runs, `left` with the import's name when the address is an import's, else a fault that
//! names the address. Nothing can run through the page, whatever the page holds.
//! Nothing here approximates a library function: `floor`, `_CIsqrt`, the sine and power thunks and D3DX have no
//! model and run only through `libraries:`.
//!
//! # The thread block
//!
//! With `imports` or `thread` in the spec the emulated thread has a block at [`TEB_BASE`] whose `+0x18` holds its
//! own address, whose `+0x2C` points at the TLS array at [`TLS_ARRAY`] (64 dwords, zero unless filled), and whose
//! `+0xE10..` are the 64 `TlsGetValue` slots; `fs` is a segment on it. A function that reads `fs:[…]` or calls
//! `TlsGetValue` gets the spec's values, and the row says it did (see Output).
//!
//! # The bump allocator
//!
//! The exe's allocator reaches a critical section, `TlsGetValue` and pool state in the exe's data that the file
//! does not initialise, so it cannot run from the file alone. `allocator: bump` replaces each listed entry point by a
//! bump allocator in the harness's own pool at [`HEAP_BASE`]: an `alloc` entry returns a zeroed block aligned to
//! 16 bytes, `free` ends the block's life (an access after it is a fault), `realloc` returns a new zeroed block
//! holding the old block's bytes. Where an entry's size and pointer are and how many bytes it pops are the spec's
//! data (the lane read them from the entry's code). Every block handed out is recorded in the row.
//!
//! # Output
//!
//! The vectors file gains header lines only; no row changes. `# imports: <name>=<model|library> …` lists the
//! models and libraries the spec made available; `# libraries:` gives each mapped module's name, base, size and
//! sha256 and where it came from; `# via: <cases> | <what>` says which cases used which model, TLS or thread-block
//! word, allocator block or slot; `# nan: <cases> | <kind>@<address>` marks cases that met one of the three places
//! the emulator differs from a processor (below).
//!
//! # Where the emulator is not the processor
//!
//! Unicorn is QEMU's model of the x86. Three cases differ from what Intel's manual says a processor does; the
//! harness does not patch the arithmetic, it marks the row:
//!
//! * `x87-snan-load`: `fld m32` / `fld m64` of a signalling NaN. The emulator keeps the bits; a processor quiets it.
//! * `sse-two-nans`: an SSE arithmetic instruction whose two operands are both NaN with different payloads. The
//!   emulator keeps the larger significand (the x87 rule); the manual says SSE keeps the first operand.
//! * `x87-nan-tie`: an x87 arithmetic instruction whose two operands are NaNs with the same significand and
//!   opposite signs. The emulator keeps the one with the sign clear; no hardware run has confirmed it.
//!
//! A marked row is not evidence. [`mercs2_formats::fn_vectors::Vectors::marks`] returns the marks of a case.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};
pub use mercs2_formats::fn_vectors::{Mark, MarkKind};
use serde::Deserialize;
use unicorn_engine::{RegisterX86, Unicorn};

use crate::fn_vectors::Num;

pub const TEB_BASE: u32 = 0x0D10_0000;
pub const TLS_ARRAY: u32 = 0x0D10_1000;
pub const TLS_BLOCK: u32 = 0x0D10_2000;
/// The harness's `FlsGetValue`: the address a library finds by name at run time (the C runtime caches it in a TLS slot).
pub const FLS_GET_VALUE: u32 = 0x0D10_4000;
pub const GDT_BASE: u32 = 0x0D11_0000;
pub const HEAP_BASE: u32 = 0x0C00_0000;
pub const HEAP_SIZE: u32 = 0x0010_0000;
const TLS_SLOTS: usize = 64;
const TEB_TLS_SLOTS: u32 = 0xE10;
/// `TEB.LastErrorValue`, the word `GetLastError` / `SetLastError` read and write.
const TEB_LAST_ERROR: u32 = 0x34;
const MAX_MODEL_BYTES: u32 = 0x0100_0000;

// ---------------------------------------------------------------------------------------------------------
// the spec

#[derive(Deserialize, Clone, Debug)]
#[serde(untagged)]
pub enum ImportsSpec {
    Word(String),
    List(Vec<String>),
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(deny_unknown_fields)]
pub struct Win32Spec {
    pub qpc: Option<Num>,
    pub qpf: Option<Num>,
    pub thread_id: Option<Num>,
    pub tick: Option<Num>,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(deny_unknown_fields)]
pub struct ThreadSpec {
    #[serde(default)]
    pub tls_slots: BTreeMap<u32, Num>,
    #[serde(default)]
    pub tls_array: BTreeMap<u32, Num>,
    #[serde(default)]
    pub teb: BTreeMap<u32, Num>,
    /// `FlsGetValue(index)` answers; a value `block` is the thread block's third page ([`TLS_BLOCK`]).
    #[serde(default)]
    pub fls: BTreeMap<u32, Num>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct AllocSpec {
    pub kind: String,
    pub entries: Vec<AllocEntrySpec>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct AllocEntrySpec {
    pub at: Num,
    pub op: String,
    pub size: Option<String>,
    pub ptr: Option<String>,
    pub pops: Option<u32>,
}

/// The service keys of a spec, as written.
#[derive(Default, Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceKeys {
    pub imports: Option<ImportsSpec>,
    pub win32: Option<Win32Spec>,
    pub thread: Option<ThreadSpec>,
    pub allocator: Option<AllocSpec>,
    pub libraries: Option<Vec<String>>,
    pub slots: Option<SlotsSpec>,
    pub dump: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(untagged)]
pub enum SlotsSpec {
    Word(String),
    Map(SlotsMap),
}

#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct SlotsMap {
    pub census: Option<String>,
}

// ---------------------------------------------------------------------------------------------------------
// models

/// A Windows or C runtime import with a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    CsNoop,
    CsOne,
    CsOneTwoArgs,
    Qpc,
    Qpf,
    TlsGet,
    TlsSet,
    ThreadId,
    LastErrorGet,
    LastErrorSet,
    FlsGet,
    Tick,
    Memset,
    Memcpy,
    Memmove,
    Strlen,
    Strncpy,
}

/// `(import name, model, bytes the callee pops, name of the model for the row)`.
pub fn model_table() -> Vec<(&'static str, Model, u32)> {
    vec![
        ("EnterCriticalSection", Model::CsNoop, 4),
        ("LeaveCriticalSection", Model::CsNoop, 4),
        ("InitializeCriticalSection", Model::CsNoop, 4),
        ("DeleteCriticalSection", Model::CsNoop, 4),
        ("TryEnterCriticalSection", Model::CsOne, 4),
        ("InitializeCriticalSectionAndSpinCount", Model::CsOneTwoArgs, 8),
        ("QueryPerformanceCounter", Model::Qpc, 4),
        ("QueryPerformanceFrequency", Model::Qpf, 4),
        ("TlsGetValue", Model::TlsGet, 4),
        ("TlsSetValue", Model::TlsSet, 8),
        ("GetCurrentThreadId", Model::ThreadId, 0),
        ("GetLastError", Model::LastErrorGet, 0),
        ("SetLastError", Model::LastErrorSet, 4),
        ("FlsGetValue", Model::FlsGet, 4),
        ("GetTickCount", Model::Tick, 0),
        ("memset", Model::Memset, 0),
        ("memcpy", Model::Memcpy, 0),
        ("memmove", Model::Memmove, 0),
        ("strlen", Model::Strlen, 0),
        ("strncpy", Model::Strncpy, 0),
    ]
}

/// The import's own name out of `dll!name` (`_CIsqrt` stays `_CIsqrt`; a stdcall decoration `_Bink@8` is cut).
pub fn bare_name(full: &str) -> &str {
    let n = full.rsplit('!').next().unwrap_or(full);
    n
}

// ---------------------------------------------------------------------------------------------------------
// the running state

#[derive(Clone, Debug)]
pub enum Where {
    Stack(u32),
    Reg(RegisterX86),
}

#[derive(Clone, Debug)]
pub struct AllocEntry {
    pub op: AllocOp,
    pub size: Option<Where>,
    pub ptr: Option<Where>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AllocOp {
    Alloc,
    Free,
    Realloc,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub addr: u32,
    pub size: u32,
    pub live: bool,
}

/// The configured services and what the current case did with them.
pub struct Active {
    pub models: HashMap<u32, (String, Model)>,
    pub entries: HashMap<u32, AllocEntry>,
    pub qpc: u64,
    pub qpf: u64,
    pub thread_id: u32,
    pub tick: u32,
    pub has_thread: bool,
    pub tls_slots: [u32; TLS_SLOTS],
    pub tls_array: [u32; TLS_SLOTS],
    pub fls: [u32; TLS_SLOTS],
    pub teb_words: BTreeMap<u32, u32>,
    pub bump: bool,
    // per case
    pub blocks: Vec<Block>,
    pub cursor: u32,
    pub used: BTreeMap<String, u32>,
    pub notes: BTreeSet<String>,
    /// Spans of memory the case's own buffers and the stack occupy, set by the machine before each case.
    pub spans: Vec<(u64, u64)>,
    /// Slot resolution (set when `slots` is configured).
    pub slots: Option<crate::fn_slots::SlotState>,
    /// Entry addresses of mapped libraries, `(address, "module!name")`, noted when executed.
    pub lib_entries: HashMap<u32, String>,
    pub lib_ranges: Vec<(u32, u32)>,
}

impl Active {
    pub fn new() -> Active {
        Active {
            models: HashMap::new(),
            entries: HashMap::new(),
            qpc: 0x1000,
            qpf: 10_000_000,
            thread_id: 1,
            tick: 0,
            has_thread: false,
            tls_slots: [0; TLS_SLOTS],
            tls_array: [0; TLS_SLOTS],
            fls: [0; TLS_SLOTS],
            teb_words: BTreeMap::new(),
            bump: false,
            blocks: Vec::new(),
            cursor: 0,
            used: BTreeMap::new(),
            notes: BTreeSet::new(),
            spans: Vec::new(),
            slots: None,
            lib_entries: HashMap::new(),
            lib_ranges: Vec::new(),
        }
    }

    /// Reset what a case accumulates.
    pub fn begin_case(&mut self) {
        self.blocks.clear();
        self.cursor = 0;
        self.used.clear();
        self.notes.clear();
    }

    pub fn note(&mut self, s: String) {
        self.notes.insert(s);
    }

    pub fn use_model(&mut self, name: &str) {
        *self.used.entry(name.to_string()).or_insert(0) += 1;
    }

    /// Everything the case did, one text per item, in a fixed order.
    pub fn via(&self) -> Vec<String> {
        let mut out: Vec<String> = self.used.iter().map(|(k, n)| format!("{k}x{n}")).collect();
        out.extend(self.notes.iter().cloned());
        out
    }

    /// Whether `[addr, addr+len)` is inside memory a model may touch.
    pub fn allowed(&self, addr: u32, len: u32, write: bool, image: (u32, u32)) -> bool {
        let (a, e) = (addr as u64, addr as u64 + len as u64);
        if self.spans.iter().any(|(b, en)| a >= *b && e <= *en) {
            return true;
        }
        if self.blocks.iter().any(|b| b.live && a >= b.addr as u64 && e <= b.addr as u64 + b.size as u64) {
            return true;
        }
        !write && a >= image.0 as u64 && e <= image.1 as u64
    }
}

impl Default for Active {
    fn default() -> Active {
        Active::new()
    }
}

/// The host a model runs in: the machine's unicorn state.
pub trait SvcHost {
    fn svc(&mut self) -> &mut Option<Box<Active>>;
    fn svc_ref(&self) -> &Option<Box<Active>>;
    fn raise(&mut self, text: String);
    fn image_span(&self) -> (u32, u32);
}

fn reg_u32<S>(uc: &Unicorn<S>, r: RegisterX86) -> u32 {
    uc.reg_read(r).unwrap_or(0) as u32
}

fn read_u32<S>(uc: &Unicorn<S>, addr: u32) -> Option<u32> {
    let b = uc.mem_read_as_vec(addr as u64, 4).ok()?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn arg<S>(uc: &Unicorn<S>, n: u32) -> u32 {
    let esp = reg_u32(uc, RegisterX86::ESP);
    read_u32(uc, esp.wrapping_add(4 + 4 * n)).unwrap_or(0)
}

fn place<S>(uc: &Unicorn<S>, w: &Where) -> u32 {
    match w {
        Where::Stack(n) => arg(uc, *n),
        Where::Reg(r) => reg_u32(uc, *r),
    }
}

fn set_eax<S>(uc: &mut Unicorn<S>, v: u32) {
    let _ = uc.reg_write(RegisterX86::EAX, v as u64);
}

fn fault<'a, S: SvcHost>(uc: &mut Unicorn<'a, S>, text: String) {
    if uc.get_data_mut().svc_ref().is_some() {
        uc.get_data_mut().raise(text);
    }
    let _ = uc.emu_stop();
}

/// Read `len` bytes at `addr` for a model; a fault stops the case.
fn model_read<'a, S: SvcHost>(uc: &mut Unicorn<'a, S>, name: &str, addr: u32, len: u32) -> Option<Vec<u8>> {
    if len > MAX_MODEL_BYTES {
        fault(uc, format!("{name}: {len} bytes is past what the model handles"));
        return None;
    }
    let image = uc.get_data().image_span();
    let ok = uc.get_data().svc_ref().as_ref().is_some_and(|a| a.allowed(addr, len, false, image));
    if !ok {
        fault(uc, format!("{name}: read {len}B outside the argument buffers at 0x{addr:08X}"));
        return None;
    }
    match uc.mem_read_as_vec(addr as u64, len as usize) {
        Ok(b) => Some(b),
        Err(_) => {
            fault(uc, format!("{name}: read {len}B unmapped 0x{addr:08X}"));
            None
        }
    }
}

fn model_write<'a, S: SvcHost>(uc: &mut Unicorn<'a, S>, name: &str, addr: u32, bytes: &[u8]) -> bool {
    let image = uc.get_data().image_span();
    let ok = uc.get_data().svc_ref().as_ref().is_some_and(|a| a.allowed(addr, bytes.len() as u32, true, image));
    if !ok {
        fault(uc, format!("{name}: write {}B outside the argument buffers at 0x{addr:08X}", bytes.len()));
        return false;
    }
    if uc.mem_write(addr as u64, bytes).is_err() {
        fault(uc, format!("{name}: write {}B unmapped 0x{addr:08X}", bytes.len()));
        return false;
    }
    true
}

/// Run the model at stub `va`: the stub's own `ret` returns to the caller afterwards.
pub fn run_model<'a, S: SvcHost>(uc: &mut Unicorn<'a, S>, va: u32) {
    let (name, model) = match uc.get_data().svc_ref().as_ref().and_then(|a| a.models.get(&va).cloned()) {
        Some(m) => m,
        None => return,
    };
    if let Some(a) = uc.get_data_mut().svc().as_mut() {
        a.use_model(&name);
    }
    match model {
        Model::CsNoop => set_eax(uc, 0),
        Model::CsOne | Model::CsOneTwoArgs => set_eax(uc, 1),
        Model::Qpc => {
            let (p, v) = (arg(uc, 0), uc.get_data().svc_ref().as_ref().map_or(0, |a| a.qpc));
            if model_write(uc, &name, p, &v.to_le_bytes()) {
                set_eax(uc, 1);
            }
        }
        Model::Qpf => {
            let (p, v) = (arg(uc, 0), uc.get_data().svc_ref().as_ref().map_or(0, |a| a.qpf));
            if model_write(uc, &name, p, &v.to_le_bytes()) {
                set_eax(uc, 1);
            }
        }
        Model::LastErrorGet => {
            let v = read_u32(uc, TEB_BASE + TEB_LAST_ERROR).unwrap_or(0);
            if let Some(a) = uc.get_data_mut().svc().as_mut() {
                a.note("GetLastError".to_string());
            }
            set_eax(uc, v);
        }
        Model::FlsGet => {
            let i = arg(uc, 0);
            let v = uc.get_data().svc_ref().as_ref().and_then(|a| a.fls.get(i as usize).copied());
            let Some(v) = v else {
                fault(uc, format!("FlsGetValue({i}): the thread block has {TLS_SLOTS} slots"));
                return;
            };
            if let Some(a) = uc.get_data_mut().svc().as_mut() {
                a.note(format!("FlsGetValue({i})"));
            }
            set_eax(uc, v);
        }
        Model::LastErrorSet => {
            let v = arg(uc, 0);
            let _ = uc.mem_write((TEB_BASE + TEB_LAST_ERROR) as u64, &v.to_le_bytes());
            if let Some(a) = uc.get_data_mut().svc().as_mut() {
                a.note(format!("SetLastError(0x{v:x})"));
            }
        }
        Model::ThreadId => {
            let v = uc.get_data().svc_ref().as_ref().map_or(0, |a| a.thread_id);
            set_eax(uc, v);
        }
        Model::Tick => {
            let v = uc.get_data().svc_ref().as_ref().map_or(0, |a| a.tick);
            set_eax(uc, v);
        }
        Model::TlsGet => {
            let i = arg(uc, 0);
            if i as usize >= TLS_SLOTS {
                fault(uc, format!("TlsGetValue({i}): the thread block has {TLS_SLOTS} slots"));
                return;
            }
            let v = read_u32(uc, TEB_BASE + TEB_TLS_SLOTS + 4 * i).unwrap_or(0);
            if let Some(a) = uc.get_data_mut().svc().as_mut() {
                a.note(format!("TlsGetValue({i})"));
            }
            set_eax(uc, v);
        }
        Model::TlsSet => {
            let (i, v) = (arg(uc, 0), arg(uc, 1));
            if i as usize >= TLS_SLOTS {
                fault(uc, format!("TlsSetValue({i}): the thread block has {TLS_SLOTS} slots"));
                return;
            }
            let _ = uc.mem_write((TEB_BASE + TEB_TLS_SLOTS + 4 * i) as u64, &v.to_le_bytes());
            if let Some(a) = uc.get_data_mut().svc().as_mut() {
                a.note(format!("TlsSetValue({i})"));
            }
            set_eax(uc, 1);
        }
        Model::Memset => {
            let (d, c, n) = (arg(uc, 0), arg(uc, 1), arg(uc, 2));
            if n > MAX_MODEL_BYTES {
                fault(uc, format!("memset: {n} bytes is past what the model handles"));
                return;
            }
            if n == 0 || model_write(uc, &name, d, &vec![c as u8; n as usize]) {
                set_eax(uc, d);
            }
        }
        Model::Memcpy | Model::Memmove => {
            let (d, s, n) = (arg(uc, 0), arg(uc, 1), arg(uc, 2));
            if model == Model::Memcpy && n > 0 && (d as u64) < s as u64 + n as u64 && (s as u64) < d as u64 + n as u64 && d != s {
                fault(uc, format!("memcpy: 0x{d:08X} and 0x{s:08X} overlap over {n} bytes; the result is undefined (use memmove, or `libraries:` for the exe's own code)"));
                return;
            }
            if n == 0 {
                set_eax(uc, d);
                return;
            }
            let Some(bytes) = model_read(uc, &name, s, n) else { return };
            if model_write(uc, &name, d, &bytes) {
                set_eax(uc, d);
            }
        }
        Model::Strlen => {
            let s = arg(uc, 0);
            let mut n = 0u32;
            loop {
                let Some(b) = model_read(uc, &name, s.wrapping_add(n), 1) else { return };
                if b[0] == 0 {
                    break;
                }
                n += 1;
                if n > MAX_MODEL_BYTES {
                    fault(uc, "strlen: no terminator".into());
                    return;
                }
            }
            set_eax(uc, n);
        }
        Model::Strncpy => {
            let (d, s, n) = (arg(uc, 0), arg(uc, 1), arg(uc, 2));
            if n > MAX_MODEL_BYTES {
                fault(uc, format!("strncpy: {n} bytes is past what the model handles"));
                return;
            }
            let mut out = vec![0u8; n as usize];
            let mut copied = 0usize;
            let mut ended = false;
            while copied < n as usize {
                let Some(b) = model_read(uc, &name, s.wrapping_add(copied as u32), 1) else { return };
                if b[0] == 0 {
                    ended = true;
                    break;
                }
                out[copied] = b[0];
                copied += 1;
            }
            // the standard leaves overlapping strncpy undefined: refuse it
            let read_end = s as u64 + copied as u64 + u64::from(ended);
            if n > 0 && (d as u64) < read_end && (s as u64) < d as u64 + n as u64 && d != s {
                fault(uc, format!("strncpy: 0x{d:08X} and 0x{s:08X} overlap; the result is undefined"));
                return;
            }
            if n == 0 || model_write(uc, &name, d, &out) {
                set_eax(uc, d);
            }
        }
    }
}

/// An allocator entry point: the bump allocator's answer.
pub fn run_alloc<'a, S: SvcHost>(uc: &mut Unicorn<'a, S>, va: u32) {
    let Some(entry) = uc.get_data().svc_ref().as_ref().and_then(|a| a.entries.get(&va).cloned()) else { return };
    let ptr = entry.ptr.as_ref().map(|w| place(uc, w));
    let size = entry.size.as_ref().map(|w| place(uc, w));
    let label = format!("bump@0x{va:08X}");
    match entry.op {
        AllocOp::Alloc | AllocOp::Realloc => {
            let size = size.unwrap_or(0);
            let block = {
                let a = uc.get_data_mut().svc().as_mut().expect("services");
                let at = (a.cursor + 15) & !15;
                // 0x10 bytes of unmapped-by-rule gap after each block
                let end = at as u64 + size as u64 + 0x10;
                if end > HEAP_SIZE as u64 {
                    None
                } else {
                    a.cursor = end as u32;
                    a.blocks.push(Block { addr: HEAP_BASE + at, size, live: true });
                    Some(HEAP_BASE + at)
                }
            };
            let Some(block) = block else {
                fault(uc, format!("{label}: the bump pool of {HEAP_SIZE:#x} bytes is full"));
                return;
            };
            let _ = uc.mem_write(block as u64, &vec![0u8; size as usize]);
            if entry.op == AllocOp::Realloc {
                let old = ptr.unwrap_or(0);
                let found = uc.get_data().svc_ref().as_ref().and_then(|a| a.blocks.iter().find(|b| b.live && b.addr == old && b.addr != block).cloned());
                if old != 0 {
                    let Some(ob) = found else {
                        fault(uc, format!("{label}: realloc of 0x{old:08X}, which is not a live block"));
                        return;
                    };
                    let n = ob.size.min(size) as usize;
                    if let Ok(bytes) = uc.mem_read_as_vec(old as u64, n) {
                        let _ = uc.mem_write(block as u64, &bytes);
                    }
                    if let Some(a) = uc.get_data_mut().svc().as_mut() {
                        if let Some(b) = a.blocks.iter_mut().find(|b| b.addr == old) {
                            b.live = false;
                        }
                    }
                }
            }
            if let Some(a) = uc.get_data_mut().svc().as_mut() {
                a.use_model(&label);
                a.note(format!("block 0x{block:08X}+{size}"));
            }
            set_eax(uc, block);
        }
        AllocOp::Free => {
            let p = ptr.unwrap_or(0);
            let known = uc.get_data().svc_ref().as_ref().is_some_and(|a| a.blocks.iter().any(|b| b.addr == p && b.live));
            if p != 0 && !known {
                fault(uc, format!("{label}: free of 0x{p:08X}, which is not a live block"));
                return;
            }
            if let Some(a) = uc.get_data_mut().svc().as_mut() {
                if let Some(b) = a.blocks.iter_mut().find(|b| b.addr == p) {
                    b.live = false;
                }
                a.use_model(&label);
                a.note(format!("free 0x{p:08X}"));
            }
            set_eax(uc, 0);
        }
    }
}

// ---------------------------------------------------------------------------------------------------------
// the three places the emulator is not the processor

/// What an instruction can be marked for, decided once per address.
#[derive(Clone, Debug)]
pub enum Watch {
    None,
    X87Load { mem: Instruction, bytes: u8 },
    Sse { insn: Instruction, lanes: u8, width: u8 },
    X87Arith { insn: Instruction },
}

pub fn classify(insn: &Instruction) -> Watch {
    use Mnemonic::*;
    match insn.mnemonic() {
        Fld if insn.op0_kind() == OpKind::Memory && matches!(insn.memory_size().size(), 4 | 8) => Watch::X87Load { mem: *insn, bytes: insn.memory_size().size() as u8 },
        Addss | Subss | Mulss | Divss | Minss | Maxss => Watch::Sse { insn: *insn, lanes: 1, width: 4 },
        Addsd | Subsd | Mulsd | Divsd | Minsd | Maxsd => Watch::Sse { insn: *insn, lanes: 1, width: 8 },
        Addps | Subps | Mulps | Divps | Minps | Maxps => Watch::Sse { insn: *insn, lanes: 4, width: 4 },
        Addpd | Subpd | Mulpd | Divpd | Minpd | Maxpd => Watch::Sse { insn: *insn, lanes: 2, width: 8 },
        Fadd | Fsub | Fmul | Fdiv | Fsubr | Fdivr | Faddp | Fsubp | Fmulp | Fdivp | Fsubrp | Fdivrp => {
            let mem_ok = !(0..insn.op_count()).any(|k| insn.op_kind(k) == OpKind::Memory) || matches!(insn.memory_size().size(), 4 | 8);
            if mem_ok {
                Watch::X87Arith { insn: *insn }
            } else {
                Watch::None
            }
        }
        _ => Watch::None,
    }
}

fn effective_address<S>(uc: &Unicorn<S>, i: &Instruction) -> Option<u32> {
    let reg = |r: Register| -> Option<u32> {
        if r == Register::None {
            return Some(0);
        }
        let id = match r {
            Register::EAX => RegisterX86::EAX,
            Register::ECX => RegisterX86::ECX,
            Register::EDX => RegisterX86::EDX,
            Register::EBX => RegisterX86::EBX,
            Register::ESP => RegisterX86::ESP,
            Register::EBP => RegisterX86::EBP,
            Register::ESI => RegisterX86::ESI,
            Register::EDI => RegisterX86::EDI,
            _ => return None,
        };
        Some(uc.reg_read(id).ok()? as u32)
    };
    let base = reg(i.memory_base())?;
    let index = reg(i.memory_index())?;
    let seg = match i.segment_prefix() {
        Register::FS => TEB_BASE,
        _ => 0,
    };
    Some(base.wrapping_add(index.wrapping_mul(i.memory_index_scale())).wrapping_add(i.memory_displacement64() as u32).wrapping_add(seg))
}

fn is_nan32(b: u32) -> bool {
    (b & 0x7F80_0000) == 0x7F80_0000 && (b & 0x007F_FFFF) != 0
}
fn is_nan64(b: u64) -> bool {
    (b & 0x7FF0_0000_0000_0000) == 0x7FF0_0000_0000_0000 && (b & 0x000F_FFFF_FFFF_FFFF) != 0
}

/// An x87 NaN as `(sign, 64-bit significand)`, from a register's 10 bytes.
fn ext_nan(b: &[u8]) -> Option<(bool, u64)> {
    if b.len() < 10 {
        return None;
    }
    let sig = u64::from_le_bytes(b[..8].try_into().ok()?);
    let se = u16::from_le_bytes([b[8], b[9]]);
    ((se & 0x7FFF) == 0x7FFF && (sig << 1) != 0).then_some((se & 0x8000 != 0, sig))
}

fn st_reg(n: u32) -> RegisterX86 {
    [RegisterX86::ST0, RegisterX86::ST1, RegisterX86::ST2, RegisterX86::ST3, RegisterX86::ST4, RegisterX86::ST5, RegisterX86::ST6, RegisterX86::ST7][n as usize & 7]
}

fn xmm_reg(r: Register) -> Option<RegisterX86> {
    let n = r.number();
    if r.is_xmm() {
        Some([RegisterX86::XMM0, RegisterX86::XMM1, RegisterX86::XMM2, RegisterX86::XMM3, RegisterX86::XMM4, RegisterX86::XMM5, RegisterX86::XMM6, RegisterX86::XMM7][n & 7])
    } else {
        None
    }
}

/// Look at the instruction about to execute at `at`; add a mark when it is one of the three cases.
pub fn check_marks<'a, S>(uc: &mut Unicorn<'a, S>, at: u32, w: &Watch) -> Option<(MarkKind, u32)> {
    match w {
        Watch::None => None,
        Watch::X87Load { mem, bytes } => {
            let ea = effective_address(uc, mem)?;
            let b = uc.mem_read_as_vec(ea as u64, *bytes as usize).ok()?;
            let snan = if *bytes == 4 {
                let v = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                is_nan32(v) && v & 0x0040_0000 == 0
            } else {
                let v = u64::from_le_bytes(b[..8].try_into().ok()?);
                is_nan64(v) && v & 0x0008_0000_0000_0000 == 0
            };
            snan.then_some((MarkKind::X87SignallingLoad, at))
        }
        Watch::Sse { insn, lanes, width } => {
            let a = xmm_reg(insn.op0_register())?;
            let av = uc.reg_read_long(a).ok()?;
            let bv: Vec<u8> = if insn.op1_kind() == OpKind::Register {
                uc.reg_read_long(xmm_reg(insn.op1_register())?).ok()?.to_vec()
            } else {
                let ea = effective_address(uc, insn)?;
                uc.mem_read_as_vec(ea as u64, (*lanes as usize) * (*width as usize)).ok()?
            };
            for l in 0..*lanes as usize {
                let o = l * *width as usize;
                let (x, y): (u64, u64) = if *width == 4 {
                    (u32::from_le_bytes(av[o..o + 4].try_into().ok()?) as u64, u32::from_le_bytes(bv[o..o + 4].try_into().ok()?) as u64)
                } else {
                    (u64::from_le_bytes(av[o..o + 8].try_into().ok()?), u64::from_le_bytes(bv[o..o + 8].try_into().ok()?))
                };
                let (nx, ny, mask) = if *width == 4 { (is_nan32(x as u32), is_nan32(y as u32), 0x007F_FFFFu64) } else { (is_nan64(x), is_nan64(y), 0x000F_FFFF_FFFF_FFFF) };
                if nx && ny && (x & mask) != (y & mask) {
                    return Some((MarkKind::SseTwoNans, at));
                }
            }
            None
        }
        Watch::X87Arith { insn } => {
            let top = uc.reg_read_long(RegisterX86::ST0).ok()?;
            let a = ext_nan(&top)?;
            let other: Vec<u8> = if let Some(k) = (0..insn.op_count()).find(|k| insn.op_kind(*k) == OpKind::Memory) {
                let _ = k;
                let ea = effective_address(uc, insn)?;
                let sz = insn.memory_size().size();
                let m = uc.mem_read_as_vec(ea as u64, sz).ok()?;
                let (sign, sig) = if sz == 4 {
                    let v = u32::from_le_bytes([m[0], m[1], m[2], m[3]]);
                    if !is_nan32(v) {
                        return None;
                    }
                    (v >> 31 != 0, 0x8000_0000_0000_0000u64 | (((v & 0x007F_FFFF) as u64) << 40))
                } else {
                    let v = u64::from_le_bytes(m[..8].try_into().ok()?);
                    if !is_nan64(v) {
                        return None;
                    }
                    (v >> 63 != 0, 0x8000_0000_0000_0000u64 | ((v & 0x000F_FFFF_FFFF_FFFF) << 11))
                };
                let mut e = sig.to_le_bytes().to_vec();
                e.extend_from_slice(&((0x7FFFu16) | if sign { 0x8000 } else { 0 }).to_le_bytes());
                e
            } else {
                // register forms: the second operand is st(i) (op0 or op1, whichever is not st0)
                let r = [insn.op0_register(), insn.op1_register()].into_iter().find(|r| r.is_st() && *r != Register::ST0).or(Some(Register::ST0))?;
                uc.reg_read_long(st_reg(r.number() as u32)).ok()?.to_vec()
            };
            let b = ext_nan(&other)?;
            (a.1 == b.1 && a.0 != b.0).then_some((MarkKind::X87NanTie, at))
        }
    }
}

/// Decode the instruction at `at` from the machine's memory.
pub fn decode_watch<S>(uc: &Unicorn<S>, at: u32) -> Watch {
    let mut bytes = [0u8; 16];
    for n in (1..=16).rev() {
        if let Ok(b) = uc.mem_read_as_vec(at as u64, n) {
            bytes[..n].copy_from_slice(&b);
            break;
        }
    }
    let mut d = Decoder::with_ip(32, &bytes, at as u64, DecoderOptions::NONE);
    classify(&d.decode())
}

// ---------------------------------------------------------------------------------------------------------
// building the services of a spec

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StubKind {
    Model,
    Alloc,
}

/// Everything a machine needs to run the spec's services.
pub struct Services {
    pub active: Active,
    /// `(address, code, kind)`: a `ret` where the call lands, and the hook that runs before it.
    pub stubs: Vec<(u32, Vec<u8>, StubKind)>,
    pub libs: Vec<std::rc::Rc<crate::fn_libs::LoadedLib>>,
    /// Import slots of the exe set from the dump `(slot, value)`.
    pub iat_pokes: Vec<(u32, u32)>,
    pub extra_imports: Vec<(u32, String)>,
    pub replace_imports: bool,
    pub slot_region: Option<(u32, u32)>,
    pub header: Vec<String>,
}

/// Where a spec's services find their files.
pub struct Ctx<'a> {
    pub spec_dir: &'a std::path::Path,
    pub dump: Option<&'a std::path::Path>,
}

/// What a machine's image says about its imports.
pub struct ImageFacts<'a> {
    /// `(slot, value, "dll!name")`
    pub imports: &'a [(u32, u32, String)],
    pub securom: Option<(u32, u32)>,
}

fn num(n: &Num) -> Result<u32, String> {
    n.get().map(|v| v as u32)
}

fn place_of(s: &str) -> Result<Where, String> {
    if let Some(n) = s.strip_prefix("stack:") {
        return n.parse().map(Where::Stack).map_err(|e| format!("allocator operand {s:?}: {e}"));
    }
    Ok(Where::Reg(match s {
        "eax" => RegisterX86::EAX,
        "ecx" => RegisterX86::ECX,
        "edx" => RegisterX86::EDX,
        "ebx" => RegisterX86::EBX,
        "esi" => RegisterX86::ESI,
        "edi" => RegisterX86::EDI,
        "ebp" => RegisterX86::EBP,
        other => return Err(format!("allocator operand {other:?}: stack:N or a register")),
    }))
}

fn word_or_block(n: &Num) -> Result<u32, String> {
    match n {
        Num::Str(s) if s == "block" => Ok(TLS_BLOCK),
        Num::Str(s) if s == "fls_get_value" => Ok(FLS_GET_VALUE),
        other => num(other),
    }
}

/// The services a spec asks for, `None` when it names none.
pub fn build(keys: &ServiceKeys, facts: &ImageFacts, ctx: &Ctx) -> Result<Option<Services>, String> {
    let any = keys.imports.is_some() || keys.win32.is_some() || keys.thread.is_some() || keys.allocator.is_some() || keys.libraries.is_some() || keys.slots.is_some();
    if !any {
        return Ok(None);
    }
    let table = model_table();
    let wanted: BTreeSet<&'static str> = match &keys.imports {
        None => BTreeSet::new(),
        Some(ImportsSpec::Word(w)) if w == "auto" => table.iter().map(|t| t.0).collect(),
        Some(ImportsSpec::Word(w)) => return Err(format!("imports: {w:?}: `auto` or a list of import names")),
        Some(ImportsSpec::List(names)) => {
            let mut out = BTreeSet::new();
            for n in names {
                let t = table.iter().find(|t| t.0 == n).ok_or_else(|| format!("imports: no model for {n:?}; models: {}", table.iter().map(|t| t.0).collect::<Vec<_>>().join(", ")))?;
                out.insert(t.0);
            }
            out
        }
    };
    let mut svc = Services { active: Active::new(), stubs: Vec::new(), libs: Vec::new(), iat_pokes: Vec::new(), extra_imports: Vec::new(), replace_imports: false, slot_region: None, header: Vec::new() };
    let a = &mut svc.active;
    if let Some(w) = &keys.win32 {
        if let Some(v) = &w.qpc {
            a.qpc = v.get()?;
        }
        if let Some(v) = &w.qpf {
            a.qpf = v.get()?;
        }
        if let Some(v) = &w.thread_id {
            a.thread_id = num(v)?;
        }
        if let Some(v) = &w.tick {
            a.tick = num(v)?;
        }
    }
    a.has_thread = keys.thread.is_some() || !wanted.is_empty();
    if let Some(t) = &keys.thread {
        for (i, v) in &t.tls_slots {
            *a.tls_slots.get_mut(*i as usize).ok_or_else(|| format!("thread.tls_slots: slot {i} of {TLS_SLOTS}"))? = word_or_block(v)?;
        }
        for (i, v) in &t.tls_array {
            *a.tls_array.get_mut(*i as usize).ok_or_else(|| format!("thread.tls_array: index {i} of {TLS_SLOTS}"))? = word_or_block(v)?;
        }
        for (o, v) in &t.teb {
            if *o as usize + 4 > 0x1000 || o % 4 != 0 {
                return Err(format!("thread.teb: offset 0x{o:x} is not a dword of the first page"));
            }
            a.teb_words.insert(*o, word_or_block(v)?);
        }
        for (i, v) in &t.fls {
            *a.fls.get_mut(*i as usize).ok_or_else(|| format!("thread.fls: index {i} of {TLS_SLOTS}"))? = word_or_block(v)?;
        }
    }
    // libraries (from the dump) and the exe's import table of that run
    let dump_path = keys.dump.as_ref().map(|d| ctx.spec_dir.join(d)).or_else(|| ctx.dump.map(|p| p.to_path_buf()));
    // the import table's descriptors that SecuROM's section carries are not the exe's own slots: slots must be aligned and outside it
    let mut import_values: Vec<(u32, u32, String)> = facts.imports.iter().filter(|(s, _, _)| s % 4 == 0 && !facts.securom.is_some_and(|(b, e)| *s >= b && *s < e)).cloned().collect();
    if let Some(names) = &keys.libraries {
        let path = dump_path.as_deref().ok_or("libraries: needs a dump: give --dump <file> or dump: in the spec")?;
        let cap = crate::fn_libs::capture(path)?;
        let mem = cap.mem()?;
        for n in names {
            let lib = crate::fn_libs::load(cap, n)?;
            svc.header.push(format!("library: {} base=0x{:08x} size=0x{:x} sha256={} pages_not_captured={} source={}", lib.name, lib.base, lib.size, lib.sha256, lib.missing_pages, lib.source));
            svc.libs.push(lib);
        }
        for (slot, value, _) in import_values.iter_mut() {
            let live = mem.u32(*slot).map_err(|e| format!("libraries: the dump's import table: {e}"))?;
            svc.iat_pokes.push((*slot, live));
            *value = live;
        }
        svc.replace_imports = true;
        svc.extra_imports.extend(import_values.iter().map(|(_, v, n)| (*v, n.clone())));
    }
    let in_lib = |v: u32| svc.libs.iter().any(|l| v >= l.base && v < l.base + l.size);
    let mut stubs: BTreeMap<u32, (Vec<u8>, StubKind)> = BTreeMap::new();
    let mut models: Vec<String> = Vec::new();
    let mut add = |v: u32, name: &str, a: &mut Active| {
        let bare = bare_name(name);
        if let Some((n, m, pops)) = table.iter().find(|t| t.0 == bare && wanted.contains(t.0)) {
            if v == 0 || stubs.contains_key(&v) {
                return;
            }
            let code = if *pops == 0 { vec![0xC3] } else { vec![0xC2, *pops as u8, 0x00] };
            stubs.insert(v, (code, StubKind::Model));
            a.models.insert(v, (n.to_string(), *m));
            models.push(format!("{n}=model"));
        }
    };
    let lib_imports: Vec<(u32, String)> = svc.libs.iter().flat_map(|l| l.imports.iter().cloned()).collect();
    for (_, v, n) in &import_values {
        if !in_lib(*v) {
            add(*v, n, &mut svc.active);
        }
    }
    for (v, n) in &lib_imports {
        if !svc.libs.iter().any(|l| *v >= l.base && *v < l.base + l.size) {
            add(*v, n, &mut svc.active);
        }
    }
    for l in &svc.libs {
        models.push(format!("{}=library", l.name));
    }
    if wanted.contains("FlsGetValue") {
        // not an import of the exe: the C runtime finds it by name and keeps its address in a TLS slot (`thread: {tls_slots: {N: fls_get_value}}`)
        stubs.insert(FLS_GET_VALUE, (vec![0xC2, 0x04, 0x00], StubKind::Model));
        svc.active.models.insert(FLS_GET_VALUE, ("FlsGetValue".to_string(), Model::FlsGet));
        models.push("FlsGetValue=model".to_string());
    }
    // the allocator
    if let Some(al) = &keys.allocator {
        if al.kind != "bump" {
            return Err(format!("allocator: kind {:?}: only `bump`", al.kind));
        }
        svc.active.bump = true;
        for e in &al.entries {
            let at = num(&e.at)?;
            let op = match e.op.as_str() {
                "alloc" => AllocOp::Alloc,
                "free" => AllocOp::Free,
                "realloc" => AllocOp::Realloc,
                other => return Err(format!("allocator entry 0x{at:08x}: op {other:?}: alloc, free or realloc")),
            };
            let size = e.size.as_deref().map(place_of).transpose()?;
            let ptr = e.ptr.as_deref().map(place_of).transpose()?;
            if matches!(op, AllocOp::Alloc | AllocOp::Realloc) && size.is_none() {
                return Err(format!("allocator entry 0x{at:08x}: {} needs size", e.op));
            }
            if matches!(op, AllocOp::Free | AllocOp::Realloc) && ptr.is_none() {
                return Err(format!("allocator entry 0x{at:08x}: {} needs ptr", e.op));
            }
            let pops = e.pops.unwrap_or(0);
            if stubs.insert(at, (if pops == 0 { vec![0xC3] } else { vec![0xC2, pops as u8, 0x00] }, StubKind::Alloc)).is_some() {
                return Err(format!("allocator entry 0x{at:08x} is also a model's address"));
            }
            svc.active.entries.insert(at, AllocEntry { op, size, ptr });
            models.push(format!("0x{at:08x}=bump-{}", e.op));
        }
    }
    svc.stubs = stubs.into_iter().map(|(v, (c, k))| (v, c, k)).collect();
    models.sort();
    models.dedup();
    if !models.is_empty() {
        svc.header.insert(0, format!("imports: {}", models.join(" ")));
    }
    if svc.active.has_thread || keys.win32.is_some() {
        let a = &svc.active;
        svc.header.push(format!("services: thread={} qpc=0x{:x} qpf={} thread_id={} tick={}", a.has_thread, a.qpc, a.qpf, a.thread_id, a.tick));
    }
    // SecuROM slots
    if let Some(sk) = &keys.slots {
        let census_path = match sk {
            SlotsSpec::Word(w) if w == "auto" => Some(
                crate::fn_slots::Census::find(ctx.spec_dir)
                    .or_else(|| crate::fn_slots::Census::find(std::path::Path::new(".")))
                    .ok_or("slots: auto found no output/_exemap_exports/pc-v10.slot_census.tsv above the spec or the current directory; give slots: {census: <path>}")?,
            ),
            SlotsSpec::Word(w) => return Err(format!("slots: {w:?}: `auto` or {{census: <path>}}")),
            SlotsSpec::Map(m) => m.census.as_ref().map(|c| ctx.spec_dir.join(c)),
        };
        let census = census_path.as_deref().map(crate::fn_slots::Census::read).transpose()?;
        let primary = match dump_path.as_deref() {
            Some(p) => Some(crate::fn_libs::capture(p)?),
            None => None,
        };
        if census.is_none() && primary.is_none() {
            return Err("slots: needs a census or a dump".into());
        }
        let region = facts.securom.or_else(|| {
            let rows = census.as_ref()?;
            let lo = rows.rows.keys().min()?;
            let hi = rows.rows.keys().max()?;
            Some((*lo, hi + 4))
        });
        svc.slot_region = region;
        svc.header.push(format!(
            "slots: census_sha256={} dump={}",
            census.as_ref().map_or("none".to_string(), |c| c.sha256.clone()),
            primary.map_or("none".to_string(), |c| format!("{} sha256={}", crate::fn_libs::dump_label(&c.path), c.sha256))
        ));
        svc.active.slots = Some(crate::fn_slots::SlotState::new(primary, census));
    }
    Ok(Some(svc))
}
