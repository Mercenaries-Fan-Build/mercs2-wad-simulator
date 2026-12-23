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
//! # Also
//!
//! * `imports: [auto, GetModuleHandleA, GetProcAddress, InterlockedIncrement, InterlockedDecrement, InterlockedExchange,
//!   InterlockedExchangeAdd, InterlockedCompareExchange]`: models `auto` leaves out (a vectors file already in a port's tests ends rows
//!   `left` at them), so a spec names them. They need the dump. `GetModuleHandleA(NULL)` is the exe's base, `GetModuleHandleA(name)` the base the
//!   dump's module list gives, matched as Microsoft's page for the function says ([`crate::fn_libs::resolve_module_name`]: the file-name part
//!   without regard to case, `.dll` appended when it has no `.`, a trailing `.` meaning no extension, a full path equal to the loaded
//!   module's path; a module the process did not have answers 0 and `ERROR_MOD_NOT_FOUND`; a path whose directory differs from the loaded
//!   module's, forward slashes, relative paths, an empty name and a bare name two modules share are not answered on that page, so the row
//!   ends, named), `GetProcAddress(module, name or ordinal)` the address the module's export table in the dump gives, a forwarded
//!   export answered with the target's address (`kernel32!DecodePointer` is `ntdll!RtlDecodePointer`); a module base that is not in the list, or
//!   a table or forward target the dump did not capture, ends the row. The names the models cover are also placed at the dump's `kernel32.dll`
//!   export addresses, since a program that found a function by name calls that address. The `Interlocked*` models are exact; they also
//!   reach the data of the mapped libraries.
//!   A call into code the spec did not map (`libraries:`) ends the row `left` at its address, as before: the C runtime's `_decode_pointer` runs
//!   `ntdll!RtlDecodePointer` as ntdll's own code (`libraries: [msvcr80.dll, ntdll.dll]`), with the process cookie the dump holds in ntdll's cache.
//! * `stubs:` recording stubs and `kind: dump`, `kind: ptr` arguments, buffer names in `thread:` words: [`crate::fn_vectors`].
//! * allocator `op: grow` (0x88CF20, the array grow): `{at: 0x0088CF20, op: grow, ptr: "stack:0", size: "stack:1"}`; `ptr` is the record
//!   `{data@0, count@4, flags@8}`, `size` the element size. It allocates `max(1, 2*count)` elements, copies `count` elements, returns the old data to the pool when
//!   bit 31 of `flags` is clear (a record whose data is not a live block of the allocator ends the row), and stores the new data and
//!   `flags = (flags & 0x40000000) | new capacity`. The new block is zero; `eax` is left as it was (the exe's is whatever its last call returned).
//!   The fastcall pool free (0x72DFD0, the block in `eax`) is `{at: 0x0072DFD0, op: free, ptr: eax}`.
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
//! # Every case starts from the same memory
//!
//! A write to any page that outlives a case is undone when the case ends, whoever made it: the guest's own write (hooks over the whole
//! mapped extent of the image, of each library and of each dump range, not only its declared `[address, address+size)`, and over the
//! stub pages) and the write of a model (`memset`, the `Interlocked*` family, the allocator entries, `SetLastError`, `TlsSetValue`: all
//! through [`keep_pages`]). Not covered: SecuROM slot bodies (a slot is resolved once per spec and stays resolved, by design), the
//! thread block pages (rewritten whole at the start of every case), and the stack, of which a case clears only the window from 16 KiB
//! below the stack pointer up (locals deeper than that are not cleared).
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
//! word, allocator block or slot; `# nan: <cases> | <kind>@<address>` marks cases that met a place where
//! the emulator differs from a processor (below).
//!
//! # Where the emulator is not the processor
//!
//! Unicorn is QEMU's model of the x86. In the cases below it differs from what Intel's manual says a processor does,
//! or the manual does not say; the harness does not patch the arithmetic, it marks the row:
//!
//! * `x87-snan-load`: `fld m32` / `fld m64` of a signalling NaN. The emulator keeps the bits; a processor quiets it.
//! * `sse-two-nans`: an SSE arithmetic instruction whose two operands are both NaN with different payloads. The
//!   emulator keeps the larger significand (the x87 rule); the manual says SSE keeps the first operand.
//! * `x87-nan-tie`: an x87 instruction of two operands (add, subtract, multiply, divide, `fpatan`, `fscale`, `fyl2x`,
//!   `fyl2xp1`, `fprem`, `fprem1`) whose two operands are NaNs with the same significand and opposite signs. The manual's
//!   rule (the larger significand) does not decide it, and no hardware run has confirmed what the emulator does.
//! * `sse-nan-tie`: an SSE add, subtract, multiply, divide, `min` or `max` (`ss`, `sd`, `ps`, `pd`, register or memory)
//!   of two NaNs with the same significand and opposite signs, when the emulator did not return the operand the manual
//!   names (the first, the destination; the second for `min`/`max`).
//! * `x87-nan-pick`: `fpatan`, `fscale`, `fyl2x`, `fyl2xp1`, `fprem`, `fprem1` of two quiet NaNs, when what the
//!   emulator left in `st0` is not the operand with the larger significand.
//!
//! These two marks are decided from the register after the instruction has run ([`Pending`]), never from what the
//! emulator is expected to do: it computes `fpatan`, `fyl2x`, `fyl2xp1`, `fprem`, `fprem1` (and `f2xm1`, `fptan`,
//! `fsin`, `fcos`, `fsincos`) in the host's `double` arithmetic, so hosts differ.
//!
//! * `x87-host-maths:<instruction>`: `fpatan`, `fyl2x`, `fyl2xp1`, `fprem`, `fprem1`, `f2xm1`, `fptan`, `fsin`,
//!   `fcos` or `fsincos` ran, whatever its operands: the emulator takes `st0` (and `st1`) to `double`, calls the
//!   host's maths and widens the answer, so no result of these is a processor's. This includes `fyl2x`/`fyl2xp1` of a
//!   zero, negative or NaN `st0`, where the emulator also leaves the stack unpopped, and `fprem`/`fprem1`, which are
//!   not exact in it either (the quotient is rounded to `double` before it is truncated).
//!
//! Not watched: the SSE3 `addsubps`/`haddps`/`hsubps` family. Not marked: `rcpss`/`rcpps`/`rsqrtss`/`rsqrtps`, which
//! the emulator computes as an exact quotient where a processor returns an approximation from its own tables.
//!
//! A marked row is not evidence. [`mercs2_formats::fn_vectors::Vectors::marks`] returns the marks of a case.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use iced_x86::{Decoder, DecoderOptions, Instruction, Mnemonic, OpKind, Register};
pub use mercs2_formats::fn_vectors::{HostMaths, Mark, MarkKind};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use unicorn_engine::{RegisterX86, Unicorn};

use crate::fn_vectors::Num;

pub const TEB_BASE: u32 = 0x0D10_0000;
pub const TLS_ARRAY: u32 = 0x0D10_1000;
pub const TLS_BLOCK: u32 = 0x0D10_2000;
/// The harness's `FlsGetValue`: the address a library finds by name at run time (the C runtime caches it in a TLS slot).
pub const FLS_GET_VALUE: u32 = 0x0D10_4000;
pub const GDT_BASE: u32 = 0x0D11_0000;
/// Where a recording stub with no `at` is: `STUB_AUTO_BASE + 0x10 * its position in the spec's list`.
pub const STUB_AUTO_BASE: u32 = 0x0D20_0000;
/// Address ranges the harness keeps for itself; a `kind: dump` range may not overlap them.
pub const RESERVED: [(u32, u32); 3] = [(HEAP_BASE, HEAP_BASE + HEAP_SIZE), (0x0D00_0000, 0x0D30_0000), (0x0E00_0000, 0x1000_0000)];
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
    pub stubs: Option<Vec<StubSpec>>,
    /// The `kind: dump` arguments of the spec; set by the spec reader, not written in YAML.
    #[serde(skip)]
    pub dump_maps: Vec<DumpMapReq>,
}

/// A recording stub: code the function calls that writes down each call's arguments and answers with a value the spec gives.
#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct StubSpec {
    pub name: String,
    /// Where the stub is. Absent: `STUB_AUTO_BASE + 0x10 * its position in the list`.
    pub at: Option<Num>,
    pub convention: String,
    /// Bytes the stub pops; absent: 0 for `cdecl`, the stack arguments for the others.
    pub pops: Option<u32>,
    #[serde(default)]
    pub args: Vec<StubArgSpec>,
    /// The value in `eax` on return: one number for every call, or a list taken one per call (a call past the end of the list ends the row).
    pub returns: Option<ReturnsSpec>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct StubArgSpec {
    pub name: String,
    pub reg: Option<String>,
    /// The argument is a pointer: also record this many bytes behind it.
    pub bytes: Option<u32>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(untagged)]
pub enum ReturnsSpec {
    Many(Vec<Num>),
    One(Num),
}

/// A range of the dump the spec maps at its original addresses (resolved from a `kind: dump` argument).
#[derive(Clone, Debug)]
pub struct DumpMapReq {
    pub name: String,
    pub address: u32,
    pub size: u32,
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
    GetModuleHandle,
    GetProcAddress,
    InterlockedIncrement,
    InterlockedDecrement,
    InterlockedExchange,
    InterlockedExchangeAdd,
    InterlockedCompareExchange,
}

/// The models `imports: auto` does not include: a spec names them (`imports: [auto, GetModuleHandleA, GetProcAddress]`),
/// because a vectors file already in a port's tests has rows that end `left` at them. They answer from the dump's module list
/// and export tables, so they need a dump.
pub fn opt_in_models() -> Vec<(&'static str, Model, u32)> {
    vec![
        ("GetModuleHandleA", Model::GetModuleHandle, 4),
        ("GetProcAddress", Model::GetProcAddress, 8),
        ("InterlockedIncrement", Model::InterlockedIncrement, 4),
        ("InterlockedDecrement", Model::InterlockedDecrement, 4),
        ("InterlockedExchange", Model::InterlockedExchange, 8),
        ("InterlockedExchangeAdd", Model::InterlockedExchangeAdd, 8),
        ("InterlockedCompareExchange", Model::InterlockedCompareExchange, 12),
    ]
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
    /// The exe's array grow entry (0x88CF20): `ptr` is the record `{data, count, flags}`, `size` the element size.
    Grow,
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
    /// Recording stubs by address.
    pub recorders: HashMap<u32, Recorder>,
    /// The calls the stubs received in this case, in call order.
    pub calls: Vec<Call>,
    /// The mapped dump ranges `[begin, end)`: memory a model may touch.
    pub map_spans: Vec<(u64, u64)>,
    /// The dump the loader models answer from (`GetModuleHandleA`, `GetProcAddress`).
    pub dump: Option<&'static crate::dump::Capture>,
}

/// One argument of a recording stub.
#[derive(Clone, Debug)]
pub struct RecArg {
    pub name: String,
    pub reg: Option<RegisterX86>,
    /// The stack slot (dword N after the return address) when the argument is not in a register.
    pub stack: u32,
    pub bytes: u32,
}

#[derive(Clone, Debug)]
pub struct Recorder {
    pub index: u32,
    pub name: String,
    pub args: Vec<RecArg>,
    /// The `eax` values, one per call; one value serves every call.
    pub returns: Vec<u32>,
    pub every_call: bool,
}

/// One recorded call: the stub's index, the return address, and each argument's word and the bytes behind it.
#[derive(Clone, Debug)]
pub struct Call {
    pub stub: u32,
    pub from: u32,
    pub args: Vec<(u32, Vec<u8>)>,
}

impl Call {
    /// The call as the vectors file holds it (see `mercs2_formats::fn_vectors::decode_calls`).
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.stub.to_le_bytes());
        out.extend_from_slice(&self.from.to_le_bytes());
        for (w, b) in &self.args {
            out.extend_from_slice(&w.to_le_bytes());
            out.extend_from_slice(b);
        }
    }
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
            recorders: HashMap::new(),
            calls: Vec::new(),
            map_spans: Vec::new(),
            dump: None,
        }
    }

    /// Reset what a case accumulates.
    pub fn begin_case(&mut self) {
        self.calls.clear();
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
    /// The pages the case has written, as they were before their first write: what [`Machine::run`](crate::fn_emu::Machine::run) puts back.
    fn dirty(&mut self) -> &mut BTreeMap<u64, Vec<u8>>;
    fn svc(&mut self) -> &mut Option<Box<Active>>;
    fn svc_ref(&self) -> &Option<Box<Active>>;
    fn raise(&mut self, text: String);
    fn image_span(&self) -> (u32, u32);
}

/// Keep every page of `[address, address+size)` as it is now, unless the case already kept it: the first write of a case
/// to a page calls this (the machine's write hooks for a guest write, [`put`] for the write of a model), and the machine
/// puts the kept pages back when the case ends, so the next case starts from the memory this one started from.
pub fn keep_pages<S: SvcHost>(uc: &mut Unicorn<'_, S>, address: u64, size: usize) {
    const PAGE: u64 = 0x1000;
    if size == 0 {
        return;
    }
    let mut page = address & !(PAGE - 1);
    let last = (address + size as u64 - 1) & !(PAGE - 1);
    while page <= last {
        if !uc.get_data_mut().dirty().contains_key(&page) {
            if let Ok(original) = uc.mem_read_as_vec(page, PAGE as usize) {
                uc.get_data_mut().dirty().insert(page, original);
            }
        }
        page += PAGE;
    }
}

/// A write a model makes to the case's memory: the pages are kept first, so it is undone with the case like a guest write.
fn put<S: SvcHost>(uc: &mut Unicorn<'_, S>, addr: u32, bytes: &[u8]) -> Result<(), unicorn_engine::uc_error> {
    keep_pages(uc, addr as u64, bytes.len());
    uc.mem_write(addr as u64, bytes)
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
    if put(uc, addr, bytes).is_err() {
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
            let _ = put(uc, TEB_BASE + TEB_LAST_ERROR, &v.to_le_bytes());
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
            let _ = put(uc, TEB_BASE + TEB_TLS_SLOTS + 4 * i, &v.to_le_bytes());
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
        Model::GetModuleHandle => {
            let p = arg(uc, 0);
            let Some(cap) = uc.get_data().svc_ref().as_ref().and_then(|a| a.dump) else {
                fault(uc, "GetModuleHandleA: no dump to answer from".into());
                return;
            };
            let (answer, label) = if p == 0 {
                (Some(uc.get_data().image_span().0), "NULL".to_string())
            } else {
                let Some(text) = model_cstr(uc, &name, p, 260) else { return };
                match crate::fn_libs::module_handle(cap, &text) {
                    Ok(h) => (h, format!("{text:?}")),
                    Err(e) => {
                        fault(uc, format!("GetModuleHandleA({text:?}): {e}"));
                        return;
                    }
                }
            };
            set_last_error(uc, if answer.is_some() { None } else { Some(126) });
            if let Some(a) = uc.get_data_mut().svc().as_mut() {
                a.note(format!("GetModuleHandleA({label})=0x{:08x}", answer.unwrap_or(0)));
            }
            set_eax(uc, answer.unwrap_or(0));
        }
        Model::InterlockedIncrement | Model::InterlockedDecrement | Model::InterlockedExchange | Model::InterlockedExchangeAdd | Model::InterlockedCompareExchange => {
            let p = arg(uc, 0);
            let in_library = uc.get_data().svc_ref().as_ref().is_some_and(|a| a.lib_ranges.iter().any(|(b, e)| p >= *b && p as u64 + 4 <= *e as u64));
            let old = if in_library {
                match read_u32(uc, p) {
                    Some(v) => v,
                    None => {
                        fault(uc, format!("{name}: read 4B unmapped 0x{p:08X}"));
                        return;
                    }
                }
            } else {
                let Some(b) = model_read(uc, &name, p, 4) else { return };
                u32::from_le_bytes([b[0], b[1], b[2], b[3]])
            };
            let (new, ret) = match model {
                Model::InterlockedIncrement => (old.wrapping_add(1), old.wrapping_add(1)),
                Model::InterlockedDecrement => (old.wrapping_sub(1), old.wrapping_sub(1)),
                Model::InterlockedExchange => (arg(uc, 1), old),
                Model::InterlockedExchangeAdd => (old.wrapping_add(arg(uc, 1)), old),
                _ => (if old == arg(uc, 2) { arg(uc, 1) } else { old }, old),
            };
            if in_library {
                let _ = put(uc, p, &new.to_le_bytes());
            } else if !model_write(uc, &name, p, &new.to_le_bytes()) {
                return;
            }
            set_eax(uc, ret);
        }
        Model::GetProcAddress => {
            let (h, p) = (arg(uc, 0), arg(uc, 1));
            let Some(cap) = uc.get_data().svc_ref().as_ref().and_then(|a| a.dump) else {
                fault(uc, "GetProcAddress: no dump to answer from".into());
                return;
            };
            match crate::fn_libs::module_list(cap) {
                Ok(list) if list.iter().any(|(_, b, _)| *b == h) => {}
                Ok(_) => {
                    fault(uc, format!("GetProcAddress: 0x{h:08X} is not the base of a module in the dump's module list"));
                    return;
                }
                Err(e) => {
                    fault(uc, format!("GetProcAddress: {e}"));
                    return;
                }
            }
            let (text, key_label);
            let key = if p < 0x1_0000 {
                key_label = format!("#{p}");
                crate::fn_libs::ProcKey::Ordinal(p)
            } else {
                let Some(t) = model_cstr(uc, &name, p, 256) else { return };
                text = t;
                key_label = format!("{text:?}");
                crate::fn_libs::ProcKey::Name(&text)
            };
            match crate::fn_libs::proc_address(cap, h, &key, 0) {
                Ok(addr) => {
                    set_last_error(uc, if addr.is_some() { None } else { Some(127) });
                    if let Some(a) = uc.get_data_mut().svc().as_mut() {
                        a.note(format!("GetProcAddress(0x{h:08x},{key_label})=0x{:08x}", addr.unwrap_or(0)));
                    }
                    set_eax(uc, addr.unwrap_or(0));
                }
                Err(e) => fault(uc, format!("GetProcAddress(0x{h:08X},{key_label}): {e}")),
            }
        }
    }
}

/// `SetLastError`'s effect on the thread block: a value, or (on success, `None`) the word left as it was.
fn set_last_error<S: SvcHost>(uc: &mut Unicorn<'_, S>, v: Option<u32>) {
    if let Some(v) = v {
        let _ = put(uc, TEB_BASE + TEB_LAST_ERROR, &v.to_le_bytes());
    }
}

/// A NUL-terminated string a model reads out of the case's memory; a fault ends the case.
fn model_cstr<'a, S: SvcHost>(uc: &mut Unicorn<'a, S>, name: &str, at: u32, max: u32) -> Option<String> {
    let mut out = Vec::new();
    for i in 0..max {
        let p = at.wrapping_add(i);
        // the loader models read names out of the case's memory, and out of the modules the spec mapped (the C runtime passes its own `"KERNEL32.DLL"`)
        let in_library = uc.get_data().svc_ref().as_ref().is_some_and(|a| a.lib_ranges.iter().any(|(b, e)| p >= *b && p < *e));
        let b = if in_library {
            match uc.mem_read_as_vec(p as u64, 1) {
                Ok(b) => b,
                Err(_) => {
                    fault(uc, format!("{name}: read 1B unmapped 0x{p:08X} (a page of the library the dump did not capture)"));
                    return None;
                }
            }
        } else {
            model_read(uc, name, p, 1)?
        };
        if b[0] == 0 {
            return Some(String::from_utf8_lossy(&out).into_owned());
        }
        out.push(b[0]);
    }
    fault(uc, format!("{name}: no terminator within {max} bytes at 0x{at:08X}"));
    None
}

/// A zeroed bump block of `size` bytes; a full pool ends the case.
fn alloc_block<'a, S: SvcHost>(uc: &mut Unicorn<'a, S>, label: &str, size: u32) -> Option<u32> {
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
        return None;
    };
    let _ = put(uc, block, &vec![0u8; size as usize]);
    Some(block)
}

/// An allocator entry point: the bump allocator's answer.
pub fn run_alloc<'a, S: SvcHost>(uc: &mut Unicorn<'a, S>, va: u32) {
    let Some(entry) = uc.get_data().svc_ref().as_ref().and_then(|a| a.entries.get(&va).cloned()) else { return };
    let ptr = entry.ptr.as_ref().map(|w| place(uc, w));
    let size = entry.size.as_ref().map(|w| place(uc, w));
    let label = format!("bump@0x{va:08X}");
    match entry.op {
        AllocOp::Grow => {
            let (s, elem) = (ptr.unwrap_or(0), size.unwrap_or(0));
            let Some(head) = model_read(uc, &label, s, 12) else { return };
            let word = |i: usize| u32::from_le_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
            let (data, count, flags) = (word(0), word(4), word(8));
            let new_cap = if count != 0 { count.wrapping_mul(2) } else { 1 };
            let Some(block) = alloc_block(uc, &label, new_cap.wrapping_mul(elem)) else { return };
            let keep = count.wrapping_mul(elem);
            if keep != 0 {
                let Some(old) = model_read(uc, &label, data, keep) else { return };
                if !model_write(uc, &label, block, &old) {
                    return;
                }
            }
            // a record whose top bit is clear owns its data: the exe returns the old block to the pool
            if (flags as i32) >= 0 && data != 0 {
                let live = uc.get_data().svc_ref().as_ref().is_some_and(|a| a.blocks.iter().any(|b| b.addr == data && b.live));
                if !live {
                    fault(uc, format!("{label}: the record at 0x{s:08X} owns its data (bit 31 clear) but 0x{data:08X} is not a live block"));
                    return;
                }
                if let Some(a) = uc.get_data_mut().svc().as_mut() {
                    if let Some(b) = a.blocks.iter_mut().find(|b| b.addr == data) {
                        b.live = false;
                    }
                }
            }
            if !model_write(uc, &label, s, &block.to_le_bytes()) || !model_write(uc, &label, s + 8, &((flags & 0x4000_0000) | new_cap).to_le_bytes()) {
                return;
            }
            if let Some(a) = uc.get_data_mut().svc().as_mut() {
                a.use_model(&label);
                a.note(format!("block 0x{block:08X}+{}", new_cap.wrapping_mul(elem)));
                a.note(format!("grow 0x{s:08X}: {count} -> {new_cap} elements of {elem}"));
            }
        }
        AllocOp::Alloc | AllocOp::Realloc => {
            let size = size.unwrap_or(0);
            let Some(block) = alloc_block(uc, &label, size) else { return };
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
                        let _ = put(uc, block, &bytes);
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

/// A recording stub was called: write down its arguments (and the bytes behind the pointers the spec named), answer with
/// the spec's value. A pointer whose bytes are not memory a model may read, or a call past the end of a `returns` list,
/// ends the case with a fault that names the stub and the argument.
pub fn run_recorder<'a, S: SvcHost>(uc: &mut Unicorn<'a, S>, va: u32) {
    let Some(rec) = uc.get_data().svc_ref().as_ref().and_then(|a| a.recorders.get(&va).cloned()) else { return };
    let esp = reg_u32(uc, RegisterX86::ESP);
    let Some(from) = read_u32(uc, esp) else {
        fault(uc, format!("stub {}: the return address at 0x{esp:08X} is unreadable", rec.name));
        return;
    };
    let mut args = Vec::new();
    for a in &rec.args {
        let word = match a.reg {
            Some(r) => reg_u32(uc, r),
            None => match read_u32(uc, esp.wrapping_add(4 + 4 * a.stack)) {
                Some(w) => w,
                None => {
                    fault(uc, format!("stub {}: argument {} is not readable on the stack", rec.name, a.name));
                    return;
                }
            },
        };
        let bytes = if a.bytes == 0 {
            Vec::new()
        } else {
            match model_read(uc, &format!("stub {} argument {}", rec.name, a.name), word, a.bytes) {
                Some(b) => b,
                None => return,
            }
        };
        args.push((word, bytes));
    }
    let n = uc.get_data().svc_ref().as_ref().map_or(0, |a| a.calls.iter().filter(|c| c.stub == rec.index).count());
    let value = if rec.every_call { rec.returns.first().copied() } else { rec.returns.get(n).copied() };
    let Some(value) = value else {
        fault(uc, format!("stub {}: call {} but `returns` lists {} values", rec.name, n + 1, rec.returns.len()));
        return;
    };
    if let Some(a) = uc.get_data_mut().svc().as_mut() {
        a.use_model(&format!("stub {}", rec.name));
        a.calls.push(Call { stub: rec.index, from, args });
    }
    set_eax(uc, value);
}

// ---------------------------------------------------------------------------------------------------------
// the places the emulator is not the processor

/// What an instruction can be marked for, decided once per address.
#[derive(Clone, Debug)]
pub enum Watch {
    None,
    X87Load { mem: Instruction, bytes: u8 },
    /// `keeps_first`: of two NaNs the processor returns the first operand (`min`/`max` return the second).
    Sse { insn: Instruction, lanes: u8, width: u8, keeps_first: bool },
    X87Arith { insn: Instruction },
    /// An x87 instruction outside the basic arithmetic: `pair` when it takes `st0` and `st1` (its two-NaN marks),
    /// `host` when the emulator computes it in the host's floating point.
    X87Other { pair: bool, host: Option<HostMaths> },
}

/// A mark that depends on what the emulator returns: decided before the next instruction runs, from the register the
/// instruction left. The emulator computes some of these in the host's own floating point, so what it returns is read
/// in each run and never assumed.
#[derive(Clone, Debug)]
pub struct Pending {
    pub at: u32,
    /// The mark the instruction earns when the register does not hold what the manual's rule gives.
    pub kind: MarkKind,
    pub reg: RegisterX86,
    /// `(byte offset in the register, the bytes the rule gives there)`.
    pub want: Vec<(usize, Vec<u8>)>,
}

impl Pending {
    /// The mark, once the instruction has run.
    pub fn resolve<S>(&self, uc: &Unicorn<S>) -> Option<(MarkKind, u32)> {
        let now = uc.reg_read_long(self.reg).ok()?;
        self.want.iter().any(|(o, b)| now.get(*o..*o + b.len()) != Some(&b[..])).then_some((self.kind, self.at))
    }
}

/// The x87 instructions the emulator computes in the host's `double`, by its `target/i386/fpu_helper.c`: every other
/// x87 helper there is integer soft-float or moves bits. `opcode-census` counts the same set in the exe.
pub fn host_maths(m: Mnemonic) -> Option<HostMaths> {
    Some(match m {
        Mnemonic::Fpatan => HostMaths::Fpatan,
        Mnemonic::Fyl2x => HostMaths::Fyl2x,
        Mnemonic::Fyl2xp1 => HostMaths::Fyl2xp1,
        Mnemonic::Fprem => HostMaths::Fprem,
        Mnemonic::Fprem1 => HostMaths::Fprem1,
        Mnemonic::F2xm1 => HostMaths::F2xm1,
        Mnemonic::Fptan => HostMaths::Fptan,
        Mnemonic::Fsin => HostMaths::Fsin,
        Mnemonic::Fcos => HostMaths::Fcos,
        Mnemonic::Fsincos => HostMaths::Fsincos,
        _ => return None,
    })
}

pub fn classify(insn: &Instruction) -> Watch {
    use Mnemonic::*;
    match insn.mnemonic() {
        Fld if insn.op0_kind() == OpKind::Memory && matches!(insn.memory_size().size(), 4 | 8) => Watch::X87Load { mem: *insn, bytes: insn.memory_size().size() as u8 },
        Addss | Subss | Mulss | Divss => Watch::Sse { insn: *insn, lanes: 1, width: 4, keeps_first: true },
        Minss | Maxss => Watch::Sse { insn: *insn, lanes: 1, width: 4, keeps_first: false },
        Addsd | Subsd | Mulsd | Divsd => Watch::Sse { insn: *insn, lanes: 1, width: 8, keeps_first: true },
        Minsd | Maxsd => Watch::Sse { insn: *insn, lanes: 1, width: 8, keeps_first: false },
        Addps | Subps | Mulps | Divps => Watch::Sse { insn: *insn, lanes: 4, width: 4, keeps_first: true },
        Minps | Maxps => Watch::Sse { insn: *insn, lanes: 4, width: 4, keeps_first: false },
        Addpd | Subpd | Mulpd | Divpd => Watch::Sse { insn: *insn, lanes: 2, width: 8, keeps_first: true },
        Minpd | Maxpd => Watch::Sse { insn: *insn, lanes: 2, width: 8, keeps_first: false },
        Fscale => Watch::X87Other { pair: true, host: None },
        m @ (Fpatan | Fyl2x | Fyl2xp1 | Fprem | Fprem1 | F2xm1 | Fptan | Fsin | Fcos | Fsincos) => Watch::X87Other { pair: matches!(m, Fpatan | Fyl2x | Fyl2xp1 | Fprem | Fprem1), host: host_maths(m) },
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

/// Look at the instruction about to execute at `at`: the marks its operands alone earn it, and the one that waits for
/// its result.
pub fn check_marks<'a, S>(uc: &mut Unicorn<'a, S>, at: u32, w: &Watch) -> (Vec<(MarkKind, u32)>, Option<Pending>) {
    match w {
        Watch::Sse { insn, lanes, width, keeps_first } => sse_marks(uc, at, insn, *lanes, *width, *keeps_first),
        Watch::X87Other { pair, host } => {
            let (mut now, pending) = if *pair { x87_pair_marks(uc, at) } else { (Vec::new(), None) };
            now.extend(host.map(|i| (MarkKind::X87HostMaths(i), at)));
            (now, pending)
        }
        _ => (check_mark(uc, at, w).into_iter().collect(), None),
    }
}

/// The two-NaN marks of an SSE instruction, over all its lanes.
fn sse_marks<S>(uc: &Unicorn<S>, at: u32, insn: &Instruction, lanes: u8, width: u8, keeps_first: bool) -> (Vec<(MarkKind, u32)>, Option<Pending>) {
    let mut now = Vec::new();
    let operands = || -> Option<(RegisterX86, Vec<u8>, Vec<u8>)> {
        let reg = xmm_reg(insn.op0_register())?;
        let av = uc.reg_read_long(reg).ok()?.to_vec();
        let bv = if insn.op1_kind() == OpKind::Register {
            uc.reg_read_long(xmm_reg(insn.op1_register())?).ok()?.to_vec()
        } else {
            let ea = effective_address(uc, insn)?;
            uc.mem_read_as_vec(ea as u64, lanes as usize * width as usize).ok()?
        };
        Some((reg, av, bv))
    };
    let Some((reg, av, bv)) = operands() else { return (now, None) };
    let mut want = Vec::new();
    let w = width as usize;
    let word = |b: &[u8]| b.iter().rev().fold(0u64, |n, x| n << 8 | u64::from(*x));
    for l in 0..lanes as usize {
        let (x, y) = (word(&av[l * w..(l + 1) * w]), word(&bv[l * w..(l + 1) * w]));
        let (nx, ny, mask, sign) = if w == 4 {
            (is_nan32(x as u32), is_nan32(y as u32), 0x007F_FFFFu64, 1u64 << 31)
        } else {
            (is_nan64(x), is_nan64(y), 0x000F_FFFF_FFFF_FFFF, 1 << 63)
        };
        if !(nx && ny) {
            continue;
        }
        if (x & mask) != (y & mask) {
            if now.is_empty() {
                now.push((MarkKind::SseTwoNans, at));
            }
        } else if x & sign != y & sign {
            // the processor returns this operand, quiet: whether the emulator did is read after the instruction
            let quiet = (mask + 1) >> 1;
            let kept = if keeps_first { x } else { y } | quiet;
            want.push((l * w, kept.to_le_bytes()[..w].to_vec()));
        }
    }
    let pending = (!want.is_empty()).then_some(Pending { at, kind: MarkKind::SseNanTie, reg, want });
    (now, pending)
}

/// The two-NaN marks of a [`Watch::X87Other`] instruction of a pair. All of them leave their result in `st0` (`fpatan` and `fyl2x` by
/// popping the stack).
fn x87_pair_marks<S>(uc: &Unicorn<S>, at: u32) -> (Vec<(MarkKind, u32)>, Option<Pending>) {
    let none = (Vec::new(), None);
    let st = |n: u32| {
        let bytes = uc.reg_read_long(st_reg(n)).ok()?;
        Some((ext_nan(&bytes)?, bytes.to_vec()))
    };
    let (Some((a, a_bytes)), Some((b, b_bytes))) = (st(0), st(1)) else { return none };
    // quiet NaNs only: bit 62 of the significand
    const QUIET: u64 = 1 << 62;
    if a.1 & QUIET == 0 || b.1 & QUIET == 0 {
        return none;
    }
    // the documented x87 rule: the larger significand; it says nothing of equal ones with opposite signs
    let kept = match a.1.cmp(&b.1) {
        std::cmp::Ordering::Less => b_bytes,
        std::cmp::Ordering::Equal if a.0 != b.0 => return (vec![(MarkKind::X87NanTie, at)], None),
        _ => a_bytes,
    };
    (Vec::new(), Some(Pending { at, kind: MarkKind::X87NanPick, reg: RegisterX86::ST0, want: vec![(0, kept)] }))
}

fn check_mark<'a, S>(uc: &mut Unicorn<'a, S>, at: u32, w: &Watch) -> Option<(MarkKind, u32)> {
    match w {
        Watch::None | Watch::Sse { .. } | Watch::X87Other { .. } => None,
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
    Recorder,
}

/// A range of the dump mapped at its own addresses.
#[derive(Clone, Debug)]
pub struct MapData {
    pub name: String,
    pub address: u32,
    pub size: u32,
    /// Runs of captured pages `(address, bytes)`.
    pub runs: Vec<(u32, Vec<u8>)>,
}

impl MapData {
    /// `len` bytes at `addr` as the dump holds them; `None` when any of them is outside the range or on a page the dump did not capture.
    pub fn bytes_at(&self, addr: u32, len: u32) -> Option<Vec<u8>> {
        if addr < self.address || addr as u64 + len as u64 > self.address as u64 + self.size as u64 {
            return None;
        }
        let (a, e) = (addr as u64, addr as u64 + len as u64);
        let (va, bytes) = self.runs.iter().find(|(va, b)| a >= *va as u64 && e <= *va as u64 + b.len() as u64)?;
        let o = (a - *va as u64) as usize;
        Some(bytes[o..o + len as usize].to_vec())
    }
}

/// A thread-block word a spec names by buffer: which table, its index, the buffer, bytes into it.
#[derive(Clone, Debug)]
pub struct NamedWord {
    pub table: ThreadTable,
    pub index: u32,
    pub name: String,
    pub add: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadTable {
    TlsSlot,
    TlsArray,
    Teb,
    Fls,
}

/// Everything a machine needs to run the spec's services.
pub struct Services {
    pub active: Active,
    pub dump_maps: Vec<MapData>,
    pub named: Vec<NamedWord>,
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

/// A thread-block word of a spec: a number, one of the harness's own addresses (`block`, `fls_get_value`), or the address
/// of a buffer of the spec (`name`, or `name+N` for N bytes into it), which is placed per case.
enum ThreadWord {
    Word(u32),
    Buffer(String, u32),
}

fn thread_word(n: &Num) -> Result<ThreadWord, String> {
    let Num::Str(s) = n else { return num(n).map(ThreadWord::Word) };
    match s.as_str() {
        "block" => return Ok(ThreadWord::Word(TLS_BLOCK)),
        "fls_get_value" => return Ok(ThreadWord::Word(FLS_GET_VALUE)),
        _ => {}
    }
    if let Ok(v) = n.get() {
        return Ok(ThreadWord::Word(v as u32));
    }
    let (name, add) = match s.split_once('+') {
        Some((name, add)) => (name.trim(), parse_add(add.trim()).ok_or_else(|| format!("thread word {s:?}: `+N` wants a number"))?),
        None => (s.trim(), 0),
    };
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(format!("thread word {s:?}: a number, `block`, `fls_get_value` or the name of a buffer (`name` or `name+N`)"));
    }
    Ok(ThreadWord::Buffer(name.to_string(), add))
}

fn parse_add(s: &str) -> Option<u32> {
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u32::from_str_radix(h, 16).ok(),
        None => s.parse().ok(),
    }
}

fn all_models() -> Vec<(&'static str, Model, u32)> {
    model_table().into_iter().chain(opt_in_models()).collect()
}

/// The models a spec's `imports` key asks for: `auto` is the core table, a list names models (and may include `auto`).
pub(crate) fn wanted_models(keys: &ServiceKeys) -> Result<BTreeSet<&'static str>, String> {
    let auto_table = model_table();
    let table = all_models();
    Ok(match &keys.imports {
        None => BTreeSet::new(),
        Some(ImportsSpec::Word(w)) if w == "auto" => auto_table.iter().map(|t| t.0).collect(),
        Some(ImportsSpec::Word(w)) => return Err(format!("imports: {w:?}: `auto` or a list of import names")),
        Some(ImportsSpec::List(names)) => {
            let mut out = BTreeSet::new();
            for n in names {
                if n == "auto" {
                    out.extend(auto_table.iter().map(|t| t.0));
                    continue;
                }
                let t = table.iter().find(|t| t.0 == n).ok_or_else(|| format!("imports: no model for {n:?}; models: auto, {}", table.iter().map(|t| t.0).collect::<Vec<_>>().join(", ")))?;
                out.insert(t.0);
            }
            out
        }
    })
}

/// What `fn-spec`'s discovery tracer runs in place of the calls a spec's services answer: `(address, code)` pairs, a `ret n`
/// (after `xor eax,eax`, or `mov eax, DISCOVERY_SCRATCH` for the calls that answer with a pointer: `TlsGetValue`, `FlsGetValue`, the
/// allocator entries) at the import's address in the exe's own table. The tracer only names the inputs a function reads; the cases are
/// found and every row run on the machine with the real models, so what these stubs return decides which inputs are named, never a row.
pub fn discovery_stubs(keys: &ServiceKeys, imports: &[(u32, u32, String)]) -> Result<Vec<(u32, Vec<u8>, String)>, String> {
    let wanted = wanted_models(keys)?;
    let table = all_models();
    let ret = |pointer: bool, pops: u32| {
        let mut code = if pointer { vec![0xB8, 0x00, 0x00, 0x00, 0x0C] } else { vec![0x33, 0xC0] };
        code.extend(if pops == 0 { vec![0xC3] } else { vec![0xC2, pops as u8, 0x00] });
        code
    };
    let mut out: BTreeMap<u32, (Vec<u8>, String)> = BTreeMap::new();
    let libs: Vec<String> = keys.libraries.iter().flatten().map(|l| l.to_ascii_lowercase()).collect();
    for (_, value, name) in imports {
        if *value == 0 {
            continue;
        }
        let bare = bare_name(name);
        if let Some((_, m, pops)) = table.iter().find(|t| t.0 == bare && wanted.contains(t.0)) {
            out.entry(*value).or_insert_with(|| (ret(matches!(m, Model::TlsGet | Model::FlsGet), *pops), name.clone()));
        } else if name.split('!').next().is_some_and(|dll| libs.iter().any(|l| l.eq_ignore_ascii_case(dll)) && dll.to_ascii_lowercase().starts_with("msvcr")) {
            // the C runtime's functions are cdecl: they pop nothing
            out.entry(*value).or_insert_with(|| (ret(false, 0), name.clone()));
        }
    }
    for e in keys.allocator.iter().flat_map(|a| a.entries.iter()) {
        let at = num(&e.at)?;
        out.insert(at, (ret(true, e.pops.unwrap_or(0)), format!("allocator entry 0x{at:08x}")));
    }
    for (i, s) in keys.stubs.iter().flatten().enumerate() {
        let (_, pops) = recorder_of(s, i as u32)?;
        out.insert(stub_address(s, i)?, (ret(false, pops), format!("stub {}", s.name)));
    }
    Ok(out.into_iter().map(|(a, (c, n))| (a, c, n)).collect())
}

/// Where recording stub number `index` of the spec's list is.
pub fn stub_address(s: &StubSpec, index: usize) -> Result<u32, String> {
    match &s.at {
        Some(n) => num(n),
        None => Ok(STUB_AUTO_BASE + 0x10 * index as u32),
    }
}

/// What a stub spec declares: the bytes the stub pops when it returns and the bytes of stack arguments it records.
pub fn stub_declared_bytes(s: &StubSpec, index: usize) -> Result<(u32, u32), String> {
    let (rec, pops) = recorder_of(s, index as u32)?;
    Ok((pops, 4 * rec.args.iter().filter(|a| a.reg.is_none()).count() as u32))
}

/// How many bytes of stack the function at `entry` pops when it returns, read from its code: every `ret` the function's own
/// branches reach (calls are not followed; a `jmp` to another address is, since that code returns for this function). `read` gives
/// up to `n` bytes of the exe's code at an address. `Err` says why the code does not settle it: an address that is not code, an
/// indirect jump, no `ret` reached, or rets that pop different amounts.
pub fn function_pops(read: &dyn Fn(u32, usize) -> Option<Vec<u8>>, entry: u32) -> Result<u32, String> {
    use iced_x86::FlowControl;
    const LIMIT: usize = 20_000;
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    let mut work = vec![entry];
    let mut pops: BTreeSet<u16> = BTreeSet::new();
    while let Some(mut at) = work.pop() {
        loop {
            if !seen.insert(at) {
                break;
            }
            if seen.len() > LIMIT {
                return Err(format!("the code reached from 0x{entry:08x} is longer than {LIMIT} instructions"));
            }
            let Some(bytes) = (1..=15).rev().find_map(|n| read(at, n).map(|b| (b, n))) else {
                return Err(format!("0x{at:08x} is not code of the exe"));
            };
            let mut padded = bytes.0.clone();
            padded.resize(15, 0);
            let insn = Decoder::with_ip(32, &padded, at as u64, DecoderOptions::NONE).decode();
            if insn.is_invalid() || insn.len() > bytes.1 {
                return Err(format!("no instruction decodes at 0x{at:08x}"));
            }
            let target = || (insn.op0_kind() == OpKind::NearBranch32).then(|| insn.near_branch32());
            match insn.flow_control() {
                FlowControl::Return => {
                    pops.insert(if insn.op_count() == 1 { insn.immediate16() } else { 0 });
                    break;
                }
                FlowControl::Next | FlowControl::Call | FlowControl::IndirectCall => at = at.wrapping_add(insn.len() as u32),
                FlowControl::ConditionalBranch => {
                    let Some(t) = target() else { return Err(format!("the branch at 0x{at:08x} has no near target")) };
                    work.push(t);
                    at = at.wrapping_add(insn.len() as u32);
                }
                FlowControl::UnconditionalBranch => match target() {
                    Some(t) => at = t,
                    None => return Err(format!("the jump at 0x{at:08x} has no near target")),
                },
                FlowControl::IndirectBranch => return Err(format!("an indirect jump at 0x{at:08x}: where it goes is not in the code")),
                FlowControl::Interrupt | FlowControl::Exception => break,
                other => return Err(format!("{other:?} at 0x{at:08x}")),
            }
        }
    }
    match pops.len() {
        0 => Err(format!("no ret is reached from 0x{entry:08x}")),
        1 => Ok(*pops.iter().next().expect("one") as u32),
        _ => Err(format!("the rets reached from 0x{entry:08x} pop different amounts: {pops:?}")),
    }
}

/// The recorder a stub spec describes, and the bytes its `ret n` pops.
fn recorder_of(s: &StubSpec, index: u32) -> Result<(Recorder, u32), String> {
    if s.name.is_empty() || !s.name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(format!("stub name {:?}: letters, digits and `_`", s.name));
    }
    let conv = s.convention.as_str();
    if !["cdecl", "stdcall", "thiscall", "fastcall"].contains(&conv) {
        return Err(format!("stub {}: no convention {conv:?} (cdecl, stdcall, thiscall, fastcall)", s.name));
    }
    let mut free: Vec<RegisterX86> = match conv {
        "thiscall" => vec![RegisterX86::ECX],
        "fastcall" => vec![RegisterX86::ECX, RegisterX86::EDX],
        _ => vec![],
    };
    let explicit: Vec<RegisterX86> = s.args.iter().filter_map(|a| a.reg.as_deref()).map(|r| place_of(r).and_then(|w| if let Where::Reg(r) = w { Ok(r) } else { Err("a register".to_string()) })).collect::<Result<_, _>>().map_err(|e| format!("stub {}: {e}", s.name))?;
    free.retain(|r| !explicit.contains(r));
    let mut free = free.into_iter();
    let mut stack = 0u32;
    let mut args = Vec::new();
    for a in &s.args {
        if a.name.is_empty() || !a.name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || s.args.iter().filter(|b| b.name == a.name).count() != 1 {
            return Err(format!("stub {}: argument name {:?} is empty, not letters/digits/`_`, or repeated", s.name, a.name));
        }
        let reg = match a.reg.as_deref() {
            Some(r) => match place_of(r)? {
                Where::Reg(r) => Some(r),
                Where::Stack(_) => return Err(format!("stub {}: argument {}: reg is a register name", s.name, a.name)),
            },
            None => free.next(),
        };
        let slot = stack;
        if reg.is_none() {
            stack += 1;
        }
        args.push(RecArg { name: a.name.clone(), reg, stack: slot, bytes: a.bytes.unwrap_or(0) });
    }
    let pops = s.pops.unwrap_or(if conv == "cdecl" { 0 } else { 4 * stack });
    if pops > 255 {
        return Err(format!("stub {}: pops {pops} does not fit `ret n`'s one-byte form used here", s.name));
    }
    let (returns, every_call) = match &s.returns {
        None => return Err(format!("stub {}: `returns` is required (a number, or a list with one value per call)", s.name)),
        Some(ReturnsSpec::One(n)) => (vec![num(n)?], true),
        Some(ReturnsSpec::Many(v)) => (v.iter().map(num).collect::<Result<Vec<_>, _>>()?, false),
    };
    Ok((Recorder { index, name: s.name.clone(), args, returns, every_call }, pops))
}

/// The services a spec asks for, `None` when it names none.
pub fn build(keys: &ServiceKeys, facts: &ImageFacts, ctx: &Ctx) -> Result<Option<Services>, String> {
    let any = keys.imports.is_some()
        || keys.win32.is_some()
        || keys.thread.is_some()
        || keys.allocator.is_some()
        || keys.libraries.is_some()
        || keys.slots.is_some()
        || keys.stubs.is_some()
        || !keys.dump_maps.is_empty();
    if !any {
        return Ok(None);
    }
    let table = all_models();
    let wanted = wanted_models(keys)?;
    let mut svc = Services { active: Active::new(), dump_maps: Vec::new(), named: Vec::new(), stubs: Vec::new(), libs: Vec::new(), iat_pokes: Vec::new(), extra_imports: Vec::new(), replace_imports: false, slot_region: None, header: Vec::new() };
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
    let mut named: Vec<NamedWord> = Vec::new();
    if let Some(t) = &keys.thread {
        for (i, v) in &t.tls_slots {
            let slot = a.tls_slots.get_mut(*i as usize).ok_or_else(|| format!("thread.tls_slots: slot {i} of {TLS_SLOTS}"))?;
            match thread_word(v)? {
                ThreadWord::Word(w) => *slot = w,
                ThreadWord::Buffer(name, add) => named.push(NamedWord { table: ThreadTable::TlsSlot, index: *i, name, add }),
            }
        }
        for (i, v) in &t.tls_array {
            let slot = a.tls_array.get_mut(*i as usize).ok_or_else(|| format!("thread.tls_array: index {i} of {TLS_SLOTS}"))?;
            match thread_word(v)? {
                ThreadWord::Word(w) => *slot = w,
                ThreadWord::Buffer(name, add) => named.push(NamedWord { table: ThreadTable::TlsArray, index: *i, name, add }),
            }
        }
        for (o, v) in &t.teb {
            if *o as usize + 4 > 0x1000 || o % 4 != 0 {
                return Err(format!("thread.teb: offset 0x{o:x} is not a dword of the first page"));
            }
            match thread_word(v)? {
                ThreadWord::Word(w) => {
                    a.teb_words.insert(*o, w);
                }
                ThreadWord::Buffer(name, add) => named.push(NamedWord { table: ThreadTable::Teb, index: *o, name, add }),
            }
        }
        for (i, v) in &t.fls {
            let slot = a.fls.get_mut(*i as usize).ok_or_else(|| format!("thread.fls: index {i} of {TLS_SLOTS}"))?;
            match thread_word(v)? {
                ThreadWord::Word(w) => *slot = w,
                ThreadWord::Buffer(name, add) => named.push(NamedWord { table: ThreadTable::Fls, index: *i, name, add }),
            }
        }
    }
    svc.named = named;
    // libraries (from the dump) and the exe's import table of that run
    let dump_path = keys.dump.as_ref().map(|d| ctx.spec_dir.join(d)).or_else(|| ctx.dump.map(|p| p.to_path_buf()));
    if wanted.contains("GetModuleHandleA") || wanted.contains("GetProcAddress") {
        let path = dump_path.as_deref().ok_or("imports: GetModuleHandleA and GetProcAddress answer from the dump's module list and export tables: give --dump <file> or dump: in the spec")?;
        svc.active.dump = Some(crate::fn_libs::capture(path)?);
    }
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
    // ranges of the dump mapped at their original addresses
    if !keys.dump_maps.is_empty() {
        let path = dump_path.as_deref().ok_or("a `kind: dump` argument needs a dump: give --dump <file> or dump: in the spec")?;
        let cap = crate::fn_libs::capture(path)?;
        let mem = cap.mem()?;
        for (i, m) in keys.dump_maps.iter().enumerate() {
            let (b, e) = (m.address as u64, m.address as u64 + m.size as u64);
            if m.size == 0 || e > 1 << 32 {
                return Err(format!("dump range {}: 0x{:08X}+0x{:X} is empty or past 4 GiB", m.name, m.address, m.size));
            }
            for (rb, re) in RESERVED {
                if b < re as u64 && (rb as u64) < e {
                    return Err(format!("dump range {}: 0x{:08X}..0x{e:08X} overlaps 0x{rb:08X}..0x{re:08X}, which the harness keeps for its pool, stack, thread block, allocator and stubs", m.name, m.address));
                }
            }
            for o in &keys.dump_maps[..i] {
                if b < o.address as u64 + o.size as u64 && (o.address as u64) < e {
                    return Err(format!("dump ranges {} and {} overlap", o.name, m.name));
                }
            }
            let mut runs: Vec<(u32, Vec<u8>)> = Vec::new();
            let mut missing = 0usize;
            let mut sha = Sha256::new();
            let mut page = m.address & !0xFFF;
            while (page as u64) < e {
                match mem.read(page, 0x1000) {
                    Ok(bytes) => {
                        sha.update(page.to_le_bytes());
                        sha.update(&bytes);
                        match runs.last_mut() {
                            Some((va, v)) if *va + v.len() as u32 == page => v.extend_from_slice(&bytes),
                            _ => runs.push((page, bytes)),
                        }
                    }
                    Err(_) => missing += 1,
                }
                page = match page.checked_add(0x1000) {
                    Some(p) => p,
                    None => break,
                };
            }
            if runs.is_empty() {
                return Err(format!("dump range {}: the dump captured none of 0x{:08X}+0x{:X}", m.name, m.address, m.size));
            }
            svc.header.push(format!(
                "dump_map: {} address=0x{:08x} size=0x{:x} sha256={:x} pages_not_captured={} dump={} dump_sha256={}",
                m.name,
                m.address,
                m.size,
                sha.finalize(),
                missing,
                crate::fn_libs::dump_label(&cap.path),
                cap.sha256
            ));
            svc.active.map_spans.push((b, e));
            svc.dump_maps.push(MapData { name: m.name.clone(), address: m.address, size: m.size, runs });
        }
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
    // a program that finds a function by name (`GetProcAddress`) calls the address the dump's export table gives: the models' names are also placed there
    if let Some(cap) = svc.active.dump {
        if let Some(k32) = crate::fn_libs::module_handle(cap, "kernel32.dll")? {
            for (n, _, _) in &table {
                if !wanted.contains(n) {
                    continue;
                }
                if let Some(addr) = crate::fn_libs::proc_address(cap, k32, &crate::fn_libs::ProcKey::Name(n), 0)? {
                    if !svc.libs.iter().any(|l| addr >= l.base && addr < l.base + l.size) {
                        add(addr, &format!("kernel32.dll!{n}"), &mut svc.active);
                    }
                }
            }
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
                "grow" => AllocOp::Grow,
                other => return Err(format!("allocator entry 0x{at:08x}: op {other:?}: alloc, free, realloc or grow")),
            };
            let size = e.size.as_deref().map(place_of).transpose()?;
            let ptr = e.ptr.as_deref().map(place_of).transpose()?;
            if matches!(op, AllocOp::Alloc | AllocOp::Realloc | AllocOp::Grow) && size.is_none() {
                return Err(format!("allocator entry 0x{at:08x}: {} needs size", e.op));
            }
            if matches!(op, AllocOp::Free | AllocOp::Realloc | AllocOp::Grow) && ptr.is_none() {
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
    // recording stubs
    for (i, s) in keys.stubs.iter().flatten().enumerate() {
        if keys.stubs.iter().flatten().take(i).any(|o| o.name == s.name) {
            return Err(format!("two stubs are named {:?}", s.name));
        }
        let at = stub_address(s, i)?;
        let (rec, pops) = recorder_of(s, i as u32)?;
        let code = if pops == 0 { vec![0xC3] } else { vec![0xC2, pops as u8, 0x00] };
        if stubs.insert(at, (code, StubKind::Recorder)).is_some() || svc.active.recorders.contains_key(&at) {
            return Err(format!("stub {}: 0x{at:08x} is already another stub's, a model's or an allocator entry's address", s.name));
        }
        svc.header.push(format!(
            "stub: {i} {} at=0x{at:08x} args={}",
            s.name,
            rec.args.iter().map(|a| if a.bytes == 0 { format!("{}:word", a.name) } else { format!("{}:{}", a.name, a.bytes) }).collect::<Vec<_>>().join(",")
        ));
        // which arguments the spec took from registers: its own line, so a reader that does not know it reads as before
        let regs: Vec<String> = s.args.iter().filter_map(|a| a.reg.as_ref().map(|r| format!("{}={r}", a.name))).collect();
        if !regs.is_empty() {
            svc.header.push(format!("stub_regs: {i} {} {}", s.name, regs.join(",")));
        }
        svc.active.recorders.insert(at, rec);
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

#[cfg(test)]
mod tests {
    use super::{check_marks, classify, function_pops, MarkKind};
    use iced_x86::{Decoder, DecoderOptions};
    use unicorn_engine::{Arch, Mode, RegisterX86, Unicorn};

    /// The marks `code` earns with `operands` in their registers when it then leaves `result` in `out`: whatever a
    /// host's emulator returns, so every host's behaviour is tried on every host.
    fn marks_when(code: &[u8], operands: [(RegisterX86, &[u8]); 2], out: RegisterX86, result: &[u8]) -> Vec<MarkKind> {
        let mut uc = Unicorn::new(Arch::X86, Mode::MODE_32).unwrap();
        for (reg, value) in operands {
            uc.reg_write_long(reg, value).unwrap();
            assert_eq!(&uc.reg_read_long(reg).unwrap()[..], value, "the register holds what was written");
        }
        let watch = classify(&Decoder::with_ip(32, code, 0x1000, DecoderOptions::NONE).decode());
        let (now, pending) = check_marks(&mut uc, 0x1000, &watch);
        uc.reg_write_long(out, result).unwrap();
        let all = now.into_iter().chain(pending.and_then(|p| p.resolve(&uc))).map(|(kind, _)| kind);
        // the host-maths mark does not depend on the result
        all.filter(|k| !matches!(k, MarkKind::X87HostMaths(_))).collect()
    }

    #[test]
    fn a_two_nan_mark_follows_what_the_emulator_returned() {
        let ext = |negative: bool, payload: u64| {
            let mut b = (0xC000_0000_0000_0000u64 | payload << 40).to_le_bytes().to_vec();
            b.extend_from_slice(&(0x7FFFu16 | u16::from(negative) << 15).to_le_bytes());
            b
        };
        // fpatan, fyl2x, fprem: st0 the larger payload, positive; st1 negative
        for code in [[0xD9u8, 0xF3], [0xD9, 0xF1], [0xD9, 0xF8]] {
            let (a, b) = (ext(false, 1), ext(true, 0));
            let run = |result: &[u8]| marks_when(&code, [(RegisterX86::ST0, &a), (RegisterX86::ST1, &b)], RegisterX86::ST0, result);
            assert_eq!(run(&a), [], "{code:02x?}: the rule's NaN");
            assert_eq!(run(&b), [MarkKind::X87NanPick], "{code:02x?}: the other operand");
            assert_eq!(run(&ext(false, 0)), [MarkKind::X87NanPick], "{code:02x?}: the rule's sign, another payload");
        }
        let xmm = |v: u32| {
            let mut b = [0u8; 16];
            b[..4].copy_from_slice(&v.to_le_bytes());
            b
        };
        // addss and minss xmm0,xmm1 in both sign orders: the processor returns the first, resp. the second operand
        for (code, keeps_first) in [([0xF3u8, 0x0F, 0x58, 0xC1], true), ([0xF3, 0x0F, 0x5D, 0xC1], false)] {
            for (x, y) in [(0xFFC0_0000u32, 0x7FC0_0000u32), (0x7FC0_0000, 0xFFC0_0000)] {
                let (x, y) = (xmm(x), xmm(y));
                let (processor, other) = if keeps_first { (x, y) } else { (y, x) };
                let run = |result: &[u8]| marks_when(&code, [(RegisterX86::XMM0, &x), (RegisterX86::XMM1, &y)], RegisterX86::XMM0, result);
                assert_eq!(run(&processor), [], "{code:02x?} {x:02x?}");
                assert_eq!(run(&other), [MarkKind::SseNanTie], "{code:02x?} {x:02x?}");
            }
        }
    }

    /// Code at 0x1000.
    fn pops(code: &[u8]) -> Result<u32, String> {
        let read = |va: u32, n: usize| {
            let o = va.checked_sub(0x1000)? as usize;
            code.get(o..o + n).map(|s| s.to_vec())
        };
        function_pops(&read, 0x1000)
    }

    #[test]
    fn a_functions_ret_says_how_many_bytes_it_pops() {
        assert_eq!(pops(&[0x33, 0xC0, 0xC3]), Ok(0), "xor eax,eax; ret");
        assert_eq!(pops(&[0x8B, 0x44, 0x24, 0x04, 0xC2, 0x0C, 0x00]), Ok(12), "ret 12");
    }

    #[test]
    fn every_ret_the_branches_reach_must_agree() {
        // test eax,eax; jz +3; ret 8; (pad) ... jz target: ret 8
        let same = [0x85, 0xC0, 0x74, 0x03, 0xC2, 0x08, 0x00, 0xC2, 0x08, 0x00];
        assert_eq!(pops(&same), Ok(8));
        let differ = [0x85, 0xC0, 0x74, 0x03, 0xC2, 0x08, 0x00, 0xC2, 0x04, 0x00];
        assert!(pops(&differ).unwrap_err().contains("different amounts"));
    }

    #[test]
    fn calls_are_not_followed_and_a_tail_jump_is_followed() {
        // call +0x20 (outside the code, never read); ret 4
        assert_eq!(pops(&[0xE8, 0x20, 0x00, 0x00, 0x00, 0xC2, 0x04, 0x00]), Ok(4));
        // jmp +1; int3; ret 16
        assert_eq!(pops(&[0xEB, 0x01, 0xCC, 0xC2, 0x10, 0x00]), Ok(16));
    }

    #[test]
    fn code_that_does_not_settle_it_says_why() {
        assert!(pops(&[0xFF, 0x20]).unwrap_err().contains("indirect jump"), "jmp [eax]");
        assert!(pops(&[0xEB, 0xFE]).unwrap_err().contains("no ret"), "jmp $");
        assert!(pops(&[0xEB, 0x7E]).unwrap_err().contains("not code"), "a jump out of the code");
        assert!(pops(&[0xCC]).unwrap_err().contains("no ret"), "int3");
    }
}
