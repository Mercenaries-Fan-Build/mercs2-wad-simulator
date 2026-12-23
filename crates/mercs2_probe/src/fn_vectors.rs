//! `fn-vectors`: run one function of the original exe in an emulator on a set of input cases and write
//! down what it did, so a port function can be tested against the exe's own machine code.
//!
//! ```text
//! mercs2_probe fn-vectors <spec.yaml> --image <exe or image.bin> [--dump <memory dump>] [--out <vectors.tsv>]
//! ```
//!
//! `--dump` is the memory dump of the running game that the spec's `libraries:` and `slots:` read (a spec may name
//! its own with `dump:`).
//!
//! # Spec (YAML, one per function)
//!
//! ```yaml
//! function: 0x00407bc0          # entry address
//! name: optional text
//! convention: cdecl             # cdecl | stdcall | thiscall | fastcall
//! pops: 8                       # optional: bytes the callee pops; default 0 for cdecl, the stack arguments otherwise
//! fpu_cw: 0x027F                # x87 control word the case runs under: 0x027F = 53-bit (main thread), 0x017F = 24-bit (workers)
//! mxcsr: 0x1F80                 # optional, SSE control/status at entry; this is the default
//! image: {path: dump/image.bin, layout: raw}   # optional: replaces --image; layout pe (default) or raw (capture image.bin at 0x400000)
//! poke: [{address: 0x00DF6B88, bytes: "00000000"}]   # image memory set before every case
//! max_steps: 100000             # default 100000
//! args:                         # left to right as the function's declaration
//!   - {name: a, kind: f32, min: -10, max: 10}  # reg: st0 | xmm0..xmm7 puts a float there instead of the stack
//!   - {name: n, kind: int, reg: eax}          # reg: eax|ecx|edx|ebx|esi|edi|ebp for int and pointer kinds
//!   - {name: dst, kind: out, size: 16, fill: 0xCD}
//!   - {name: src, kind: in, size: 12, fields: [{name: x, offset: 0, kind: f32, min: -1, max: 1}]}
//!   - {name: self, kind: this, size: 64, fields: [{name: arr, offset: 0x74, kind: ptr, to: items}]}
//!   - {name: items, kind: heap, size: 48}     # in the pool, not passed: other fields point to it
//!   - {name: seed, kind: global, address: 0x00DFCBAC, size: 4}   # written at its address before the call
//! capture: [eax, "edx:eax", st0, fpsw, xmm0, xmm0_lo32, xmm0_lo64, "out:dst", this, "mem:0x00DF6B88:4"]
//! cases:                                      # explicit cases
//!   - [1.5, 3, "00…"]                         # a list: the call's arguments in order (out, global and heap take none)
//!   - {a: 2.5, self: {arr: null}, seed: "01000000"}   # a map: any argument by name, the rest at their defaults
//! generate: {seed: 7, count: 200, edges: true}  # edge cases first (unless edges: false), then `count` seeded random cases
//! imports: auto                               # services the function may call through: see below
//! ```
//!
//! Further keys on an argument or a field: `edges: bounded` (an integer's edge values that lie in its `min`/`max`,
//! plus those two ends, instead of `0, 1, -1, i32::MIN, i32::MAX` whatever the bounds) and `edges: none` or `edges:
//! false` (the slot takes its default and the seeded draws only, so a count stays a count); a `ptr` field takes
//! `at: N` to hold the address `N` bytes into the target (`{name: p, offset: 0, kind: ptr, to: poly, at: 0x20}`).
//! A `global` takes `fields` like any buffer, so a scalar global is bounded with `min`/`max` on its field.
//! Without these keys edges and pointers are as they always were.
//!
//! # Services
//!
//! `imports`, `win32`, `thread`, `allocator`, `libraries`, `slots` and `dump` let a function run through the imports
//! it calls, the thread block it reads, the allocator it uses, the C runtime and D3DX code it calls, and the SecuROM
//! slots it jumps through; they are documented in [`crate::fn_services`], [`crate::fn_libs`] and [`crate::fn_slots`].
//! A spec without them behaves as before: a call through an import ends the row `left`, named.
//!
//! # Recording stubs, dump ranges, pointer arguments
//!
//! ```yaml
//! stubs:                                  # code the function calls that records each call and answers with the spec's value
//!   - name: castray
//!     convention: thiscall                # cdecl | stdcall | thiscall (first 4-byte argument in ecx) | fastcall (ecx, edx)
//!     args: [{name: shape}, {name: ray, bytes: 48}, {name: collector}]   # a word each; `bytes: N` also records N bytes behind the pointer
//!     # a callee that takes an argument in a register: {name: this_voice, reg: eax}; eax, ecx, edx, ebx, esi, edi or ebp,
//!     # in the list where the test wants it. It takes no stack word, and `bytes` works on it too.
//!     returns: 0                          # eax: one value for every call, or a list taken one per call (a call past its end ends the row)
//!     # at: 0x…                           # absent: 0x0D200000 + 0x10 * its position in the list; an address in the image replaces the code there
//! args:
//!   - {name: vt, kind: heap, size: 0x20, fields: [{name: slot4, offset: 0x10, kind: stub, to: castray}]}   # a vtable slot holding the stub's address
//!   - {name: world, kind: dump, address: 0x1C9D2000, size: 0x2000, fields: [{name: x, offset: 0x40, kind: f32}]}   # a range of the dump at its own addresses
//!   - {name: obj, kind: ptr, to: world, at: 0x20}                      # an argument that is the address of another argument's buffer, `at` bytes in
//! thread: {tls_slots: {22: tls, 3: "buf+8"}}                          # a thread-block word that is a buffer's address (this case's), `name+N` for N bytes in
//! capture: [calls, "calls:castray"]                                   # the recorded calls: all stubs, or one
//! ```
//!
//! # What the tool can and cannot know about a stub's argument count
//!
//! A stub records the words it finds where its declaration says the arguments are. The stub cannot see how many arguments its caller
//! pushed: a caller that keeps a frame pointer (`push ebp; mov ebp,esp; … mov esp,ebp; pop ebp`) restores `esp` itself, so a stub declared
//! with 3 stdcall arguments called with 2 pushed returns normally and records the caller's saved `ebp` as its third argument, and the row
//! ends `returned`. Only the exe's code can say, and only where there is code to read:
//!
//! * a stub with `at:` on the address of a function of the image is **checked** when the spec loads: every `ret` the function's own
//!   branches reach must pop the bytes the stub declares (`ret imm16` for a callee-cleans function, a plain `ret` for `cdecl`), and for
//!   `stdcall`/`thiscall`/`fastcall` the declared stack arguments must be that many bytes. A mismatch refuses the spec, naming the stub,
//!   the address and the `ret`. The header line is `# stub_args: <i> <name> checked ret=<bytes> at=0x<function>`;
//! * a stub that is a vtable slot (`kind: stub` field, or any address with no function of the image behind it) has **no source but the
//!   spec's author**. The same is true of a `cdecl` stub at a real function (its plain `ret` does not say how many arguments its callers
//!   push), and of a function whose code does not settle the matter (an indirect jump, rets that pop different amounts). The vectors file
//!   says so, one line per such stub: `# stub_args: <i> <name> unchecked <reason>`
//!   ([`mercs2_formats::fn_vectors::Vectors::stub_arg_checks`]), so a reader of the file sees which recorded argument counts are the spec's
//!   word. A call that pushes another number of arguments than declared is **not detected** for these stubs; read the caller's code for it.
//!
//! A stub is entered only at its own address: any other address of its bytes ends the case, named. The page of a stub is not memory the
//! function may read or write: a data read or write of a page the harness filled with stubs, or of the bytes a stub replaces in the image,
//! ends the case, named (`data read of 4B at 0x…: … a stub page …`); a write is undone for the next case. A pointer argument with `bytes` whose
//! bytes the case's buffers, the stack, the allocator's blocks, the dump ranges and the image do not hold ends the case, named.
//! The `calls` output is `u32 count` then per call `u32 stub index, u32 return address`, and per argument `u32 word` and (with `bytes`)
//! the bytes; the `# stub:` header lines declare the layout and [`mercs2_formats::fn_vectors::Vectors::calls`] decodes it. The words are the
//! emulator's addresses: a test compares the bytes and the plain words, not pointers.
//!
//! A `dump` range is mapped (page by page, at its own addresses, from the capture named by `--dump`/`dump:`) and is not an argument; its
//! `fields` replace the dump's bytes per case (a field with no `default` keeps the dump's bytes until a case sets it; `ptr` and `stub` fields
//! hold addresses) and `out:<name>` captures the range. The range is page-granular: the pages hold the dump's bytes throughout. A page the
//! dump did not capture is unmapped, and an access to it (or to any address outside the mapped pages, including a pointer inside the range
//! that leaves it) ends the row `fault`, naming the address: nothing reads as zeros. A range may not overlap the image, a library or the
//! harness's own ranges (`0x0C000000..0x0C100000`, `0x0D000000..0x0D300000`, `0x0E000000..0x10000000`). The header carries
//! `# dump_map: <name> address=… size=… sha256=… pages_not_captured=N dump=<label> dump_sha256=…`.
//!
//! Arg kinds: `int` (4 bytes; `min`/`max` default the i32 range), `f32`, `f64` (default range ±1000),
//! `in` / `out` / `inout` (a pointer to a `size`-byte buffer; `in` and `inout` are generated, `out` starts
//! as `fill`, default 0xCD), `this` (as `inout`), `heap` and `global` (buffers that are not arguments). A
//! buffer without `fields` is generated as raw bytes; with `fields` it starts as `fill` (default 0) and each
//! field (`u8`, `u16`, `int`, `f32`, `f64` at `offset`; `ptr` holds the pool address of the argument named by
//! `to`) is generated. Explicit-case values: a number, `"0x…"` (raw bits), `"inf"`, `"-inf"`, `"nan"`, `"-0"`;
//! a buffer takes a hex string, or a map of field name to value over its default bytes; `null` makes a buffer
//! pointer NULL. Buffers sit in a pool, each with unmapped-by-rule gaps: an access outside the case's buffers
//! is a fault.
//!
//! In a case, a `ptr` or `stub` field takes a number or `null` too: the field then holds that word (`null` is 0) in place
//! of the address. A `ptr` *argument* takes `null` or nothing.
//!
//! # Nothing in a spec is ignored
//!
//! A spec is refused, naming its line, when it says something that would not be used: a key that does not apply to the
//! argument's or field's kind (`min` on a buffer, `default` on a `ptr` field, `reg` on a `global`, …), a number that does
//! not fit where it goes (an int field, a bound, `fill`, a `"0x…"` bound on a float), an empty `min`..`max`, two values
//! for one place (two arguments in one register, two arguments or fields of one name, overlapping fields, a `poke` under
//! a global, dump field or stub), a `null` global, and a service key that nothing reads (`win32.tick` without
//! `GetTickCount` in `imports`, `thread.fls` without `FlsGetValue`, `dump:` with nothing that reads a dump). Explicit
//! cases that come out identical are one case (as generated ones are).
//!
//! Registers: `thiscall` puts the first non-`reg` 4-byte argument in ecx, `fastcall` the first two in ecx and
//! edx; every other argument is on the stack in order, pushed so the first is nearest the return address.
//! Registers a case does not set hold sentinels that point at unmapped memory; SSE registers are zero.
//!
//! # Generated cases
//!
//! Each generated slot (a scalar argument, a buffer field, a buffer without fields) takes each of its edge
//! values with every other slot at its default (`default`, else the middle of its range, else 0); then every
//! slot takes its i-th edge together; then `count` uniform draws from a splitmix64 stream seeded with `seed`.
//! Identical cases are kept once. Edges: int 0, 1, -1, i32 min, i32 max (and the range's ends); f32/f64 ±0, ±1,
//! the smallest and largest denormal, the smallest normal, ±max, ±inf, a quiet and a signalling NaN; a raw
//! buffer all 0x00 and all 0xFF.
//!
//! # Output
//!
//! The vectors file documented in [`mercs2_formats::fn_vectors`]. A case that returns with a stack pointer
//! other than the convention leaves ends `badstack`: the declared convention (or `pops`) is wrong.

mod check;

use check::{at_line, Seg};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use std::collections::BTreeMap;

use mercs2_formats::fn_vectors::{case_list, encode_hex, End, Mark};
use serde::Deserialize;
use serde_norway::Value;
use sha2::{Digest, Sha256};

use crate::fn_emu::{Machine, MappedImage, Reg, Run, Setup, Stop, POOL_BASE, STACK_TOP};
use crate::fn_services::{AllocSpec, Ctx, DumpMapReq, ImageFacts, ImportsSpec, MapData, NamedWord, ServiceKeys, SlotsSpec, StubSpec, ThreadSpec, Win32Spec};

const FORMAT: u32 = 1;
const USAGE: &str = "usage: mercs2_probe fn-vectors <spec.yaml> --image <exe or image.bin> [--out <vectors.tsv>]";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    function: Num,
    name: Option<String>,
    convention: String,
    pops: Option<u32>,
    fpu_cw: Num,
    mxcsr: Option<Num>,
    image: Option<ImageSpec>,
    #[serde(default)]
    poke: Vec<PokeSpec>,
    max_steps: Option<u64>,
    args: Vec<ArgSpec>,
    capture: Vec<String>,
    #[serde(default)]
    cases: Vec<Value>,
    generate: Option<Generate>,
    imports: Option<ImportsSpec>,
    win32: Option<Win32Spec>,
    thread: Option<ThreadSpec>,
    allocator: Option<AllocSpec>,
    libraries: Option<Vec<String>>,
    slots: Option<SlotsSpec>,
    dump: Option<String>,
    stubs: Option<Vec<StubSpec>>,
}

impl Spec {
    fn service_keys(&self) -> Result<ServiceKeys, String> {
        let mut dump_maps = Vec::new();
        for a in self.args.iter().filter(|a| a.kind == "dump") {
            let address = a.address.as_ref().ok_or_else(|| format!("arg {}: a dump range needs address", a.name))?.get()? as u32;
            let size = a.size.ok_or_else(|| format!("arg {}: a dump range needs size", a.name))? as u32;
            dump_maps.push(DumpMapReq { name: a.name.clone(), address, size });
        }
        Ok(ServiceKeys {
            imports: self.imports.clone(),
            win32: self.win32.clone(),
            thread: self.thread.clone(),
            allocator: self.allocator.clone(),
            libraries: self.libraries.clone(),
            slots: self.slots.clone(),
            dump: self.dump.clone(),
            stubs: self.stubs.clone(),
            dump_maps,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImageSpec {
    path: String,
    layout: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PokeSpec {
    address: Num,
    bytes: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Generate {
    seed: Option<u64>,
    count: Option<usize>,
    edges: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ArgSpec {
    name: String,
    kind: String,
    reg: Option<String>,
    size: Option<usize>,
    address: Option<Num>,
    fill: Option<Num>,
    min: Option<Value>,
    max: Option<Value>,
    default: Option<Value>,
    #[serde(default)]
    fields: Vec<FieldSpec>,
    edges: Option<EdgesSpec>,
    /// For kind `ptr`: the buffer, heap, `this` or `dump` argument whose address the argument holds (`at` bytes into it).
    to: Option<String>,
    at: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FieldSpec {
    name: String,
    offset: usize,
    kind: String,
    min: Option<Value>,
    max: Option<Value>,
    default: Option<Value>,
    /// For kind `ptr`: the name of the buffer, heap or `this` argument whose address the field holds.
    to: Option<String>,
    /// For kind `ptr`: the field holds the target's address plus this many bytes (a pointer into the middle of
    /// another buffer).
    at: Option<usize>,
    edges: Option<EdgesSpec>,
}

/// Which edge values a generated slot takes: `all` (the default), `bounded` (an integer's edges that lie inside its
/// `min`/`max`, and those two ends), or `none` / `false` (only its default and the seeded draws, so a count stays a count).
#[derive(Deserialize, Clone, Debug)]
#[serde(untagged)]
enum EdgesSpec {
    Flag(bool),
    Word(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum EdgeMode {
    All,
    Bounded,
    None,
}

impl EdgesSpec {
    fn mode(spec: &Option<EdgesSpec>) -> Result<EdgeMode, String> {
        Ok(match spec {
            None => EdgeMode::All,
            Some(EdgesSpec::Flag(true)) => EdgeMode::All,
            Some(EdgesSpec::Flag(false)) => EdgeMode::None,
            Some(EdgesSpec::Word(w)) => match w.as_str() {
                "all" => EdgeMode::All,
                "bounded" => EdgeMode::Bounded,
                "none" => EdgeMode::None,
                other => return Err(format!("edges: {other:?}: all, bounded, none or false")),
            },
        })
    }
}

/// A number written as a YAML integer or a `"0x…"` / decimal string.
#[derive(Deserialize, Clone, Debug)]
#[serde(untagged)]
pub(crate) enum Num {
    Int(i64),
    Str(String),
}

impl Num {
    pub(crate) fn get(&self) -> Result<u64, String> {
        match self {
            Num::Int(i) => Ok(*i as u64),
            Num::Str(s) => parse_u64(s),
        }
    }
}

fn parse_u64(s: &str) -> Result<u64, String> {
    let t = s.trim();
    let (neg, t) = match t.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, t),
    };
    let v = match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        Some(h) => u64::from_str_radix(h, 16),
        None => t.parse::<u64>(),
    }
    .map_err(|e| format!("number {s:?}: {e}"))?;
    Ok(if neg { v.wrapping_neg() } else { v })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Int,
    U8,
    U16,
    F32,
    F64,
}

impl Kind {
    fn parse(s: &str) -> Result<Kind, String> {
        Ok(match s {
            "int" | "u32" | "i32" => Kind::Int,
            "u8" => Kind::U8,
            "u16" => Kind::U16,
            "f32" => Kind::F32,
            "f64" => Kind::F64,
            other => return Err(format!("no scalar kind {other:?} (int, u8, u16, f32, f64)")),
        })
    }

    fn width(self) -> usize {
        match self {
            Kind::U8 => 1,
            Kind::U16 => 2,
            Kind::Int | Kind::F32 => 4,
            Kind::F64 => 8,
        }
    }

    fn is_float(self) -> bool {
        matches!(self, Kind::F32 | Kind::F64)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Convention {
    Cdecl,
    Stdcall,
    Thiscall,
    Fastcall,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ArgKind {
    Scalar(Kind),
    In,
    Out,
    InOut,
    This,
    /// Not an argument: `size` bytes at `address` that the case writes before the call.
    Global,
    /// Not an argument: a `size`-byte object in the pool that `ptr` fields of other arguments point to.
    Heap,
    /// Not an argument: `size` bytes of the memory dump at `address`, mapped at that address; `fields` override
    /// individual words per case, the rest stay as the dump has them.
    Dump,
    /// A pointer argument: the address of another argument's buffer (or dump range) plus `at`.
    Ptr,
}

struct Arg {
    /// For `Ptr`: the target's name, the target's index (set once every argument is known) and the offset into it.
    to: Option<String>,
    target: Option<usize>,
    at: usize,
    name: String,
    kind: ArgKind,
    reg: Option<Reg>,
    /// A float argument that enters on the x87 stack.
    st0: bool,
    /// A float argument that enters in this SSE register (0..8).
    xmm: Option<usize>,
    size: usize,
    fill: u8,
    address: u32,
}

/// The `min`, `max` and `default` a spec gave a scalar.
#[derive(Clone, Copy)]
struct Bounds<'a> {
    min: Option<&'a Value>,
    max: Option<&'a Value>,
    default: Option<&'a Value>,
}

/// One generated value: a scalar argument, a buffer field, or a buffer with no fields.
struct Slot {
    arg: usize,
    offset: usize,
    /// `None`: raw bytes of `len`.
    kind: Option<Kind>,
    len: usize,
    min: Option<f64>,
    max: Option<f64>,
    default: Vec<u8>,
    edges: Vec<Vec<u8>>,
    /// The field's name for an explicit case's map.
    field: Option<String>,
    /// A `ptr` field: the argument whose buffer address it holds (set once every argument is known).
    ptr_to: Option<usize>,
    ptr_name: Option<String>,
    /// A `ptr` field's offset into its target.
    ptr_at: usize,
    /// A field the spec fixes (a `stub` field holds its stub's address): draws and edges leave it alone.
    fixed: bool,
    /// A field of a `dump` range with no `default`: a case that does not set it keeps the dump's bytes.
    keep: bool,
}

fn value_f64(v: &Value) -> Result<f64, String> {
    match v {
        Value::Number(n) => n.as_f64().ok_or_else(|| format!("number {n}")),
        Value::String(s) => {
            let t = s.trim();
            match t {
                "inf" => Ok(f64::INFINITY),
                "-inf" => Ok(f64::NEG_INFINITY),
                _ => parse_u64(t).map(|u| u as i64 as f64).or_else(|_| t.parse::<f64>().map_err(|e| format!("{t:?}: {e}"))),
            }
        }
        other => Err(format!("not a number: {other:?}")),
    }
}

/// An integer written in decimal or `0x…`, with its sign.
fn parse_int(s: &str) -> Result<i128, String> {
    let t = s.trim();
    let (neg, digits) = match t.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, t),
    };
    let v = i128::from(parse_u64(digits)?);
    Ok(if neg { -v } else { v })
}

/// `v` in `width` bytes: unsigned, or negative as two's complement. A value the bytes cannot hold is refused.
fn int_bits(width: usize, v: i128) -> Result<u64, String> {
    let bits = 8 * width as u32;
    if v < -(1i128 << (bits - 1)) || v >= 1i128 << bits {
        return Err(format!("{v} does not fit {width} byte(s)"));
    }
    Ok(v as u64)
}

/// A finite number as a float kind's bits; one the kind can only hold as an infinity is refused.
fn finite_bits(kind: Kind, x: f64) -> Result<u64, String> {
    if kind == Kind::F32 && x.is_finite() && (x as f32).is_infinite() {
        return Err(format!("{x:e} does not fit an f32"));
    }
    Ok(from_f64(kind, x))
}

/// The little-endian bytes of a scalar from a spec or case value.
fn scalar_bytes(kind: Kind, v: &Value) -> Result<Vec<u8>, String> {
    let w = kind.width();
    let bits: u64 = match v {
        Value::String(s) => {
            let t = s.trim();
            match (kind, t) {
                (Kind::F32, "nan") => 0x7FC0_0000,
                (Kind::F64, "nan") => 0x7FF8_0000_0000_0000,
                (Kind::F32, "-nan") => 0xFFC0_0000,
                (Kind::F64, "-nan") => 0xFFF8_0000_0000_0000,
                (Kind::F32, "inf") => f32::INFINITY.to_bits() as u64,
                (Kind::F32, "-inf") => f32::NEG_INFINITY.to_bits() as u64,
                (Kind::F64, "inf") => f64::INFINITY.to_bits(),
                (Kind::F64, "-inf") => f64::NEG_INFINITY.to_bits(),
                (Kind::F32, "-0") | (Kind::F32, "-0.0") => 0x8000_0000,
                (Kind::F64, "-0") | (Kind::F64, "-0.0") => 0x8000_0000_0000_0000,
                _ if t.starts_with("0x") || t.starts_with("0X") => int_bits(w, parse_int(t)?)?,
                _ if kind.is_float() => finite_bits(kind, t.parse::<f64>().map_err(|e| format!("{t:?}: {e}"))?)?,
                _ => int_bits(w, parse_int(t)?)?,
            }
        }
        Value::Number(n) if kind.is_float() => finite_bits(kind, n.as_f64().ok_or_else(|| format!("number {n}"))?)?,
        Value::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => int_bits(w, i.into())?,
            (_, Some(u)) => int_bits(w, u.into())?,
            _ => return Err(format!("{n} is not an integer")),
        },
        other => return Err(format!("not a scalar: {other:?}")),
    };
    Ok(bits.to_le_bytes()[..w].to_vec())
}

fn from_f64(kind: Kind, x: f64) -> u64 {
    if kind == Kind::F32 {
        (x as f32).to_bits() as u64
    } else {
        x.to_bits()
    }
}

fn edge_bits(kind: Kind) -> Vec<Vec<u8>> {
    let w = kind.width();
    let list: Vec<u64> = match kind {
        Kind::Int => vec![0, 1, 0xFFFF_FFFF, 0x8000_0000, 0x7FFF_FFFF],
        Kind::U8 => vec![0, 1, 0xFF, 0x80, 0x7F],
        Kind::U16 => vec![0, 1, 0xFFFF, 0x8000, 0x7FFF],
        Kind::F32 => vec![
            0x0000_0000,
            0x8000_0000,
            0x3F80_0000,
            0xBF80_0000,
            0x0000_0001,
            0x007F_FFFF,
            0x0080_0000,
            0x7F7F_FFFF,
            0xFF7F_FFFF,
            0x7F80_0000,
            0xFF80_0000,
            0x7FC0_0000,
            0x7FA0_0000,
        ],
        Kind::F64 => vec![
            0,
            0x8000_0000_0000_0000,
            0x3FF0_0000_0000_0000,
            0xBFF0_0000_0000_0000,
            1,
            0x000F_FFFF_FFFF_FFFF,
            0x0010_0000_0000_0000,
            0x7FEF_FFFF_FFFF_FFFF,
            0xFFEF_FFFF_FFFF_FFFF,
            0x7FF0_0000_0000_0000,
            0xFFF0_0000_0000_0000,
            0x7FF8_0000_0000_0000,
            0x7FF4_0000_0000_0000,
        ],
    };
    list.into_iter().map(|b| b.to_le_bytes()[..w].to_vec()).collect()
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

impl Slot {
    fn scalar(arg: usize, offset: usize, kind: Kind, b: Bounds, field: Option<String>, mode: EdgeMode) -> Result<Slot, String> {
        let min = b.min.map(value_f64).transpose()?;
        let max = b.max.map(value_f64).transpose()?;
        let default = match b.default {
            Some(v) => scalar_bytes(kind, v)?,
            None => {
                let mid = match (min, max) {
                    (Some(a), Some(b)) => (a + b) / 2.0,
                    (Some(a), None) => a,
                    (None, Some(b)) => b,
                    (None, None) => 0.0,
                };
                if kind.is_float() {
                    from_f64(kind, mid).to_le_bytes()[..kind.width()].to_vec()
                } else {
                    (mid as i64 as u64).to_le_bytes()[..kind.width()].to_vec()
                }
            }
        };
        let mut edges = edge_bits(kind);
        if mode == EdgeMode::Bounded {
            edges.retain(|e| {
                let mut b = [0u8; 8];
                b[..e.len()].copy_from_slice(e);
                let bits = u64::from_le_bytes(b);
                let v = match kind {
                    Kind::Int => bits as u32 as i32 as f64,
                    Kind::U8 | Kind::U16 => bits as f64,
                    Kind::F32 => f32::from_bits(bits as u32) as f64,
                    Kind::F64 => f64::from_bits(bits),
                };
                !v.is_nan() && min.is_none_or(|lo| v >= lo) && max.is_none_or(|hi| v <= hi)
            });
        }
        for bound in [min, max].into_iter().flatten() {
            let b = if kind.is_float() { from_f64(kind, bound) } else { bound as i64 as u64 };
            edges.push(b.to_le_bytes()[..kind.width()].to_vec());
        }
        if mode == EdgeMode::None {
            edges.clear();
        }
        Ok(Slot { arg, offset, kind: Some(kind), len: kind.width(), min, max, default, edges, field, ptr_to: None, ptr_name: None, ptr_at: 0, fixed: false, keep: false })
    }

    /// A field that holds a fixed word (a recording stub's address).
    fn fixed_word(arg: usize, offset: usize, field: String, word: u32) -> Slot {
        Slot { arg, offset, kind: Some(Kind::Int), len: 4, min: None, max: None, default: word.to_le_bytes().to_vec(), edges: Vec::new(), field: Some(field), ptr_to: None, ptr_name: None, ptr_at: 0, fixed: true, keep: false }
    }

    fn raw(arg: usize, len: usize, fill: u8, mode: EdgeMode) -> Slot {
        let edges = if mode == EdgeMode::None { Vec::new() } else { vec![vec![0; len], vec![0xFF; len]] };
        Slot { arg, offset: 0, kind: None, len, min: None, max: None, default: vec![fill; len], edges, field: None, ptr_to: None, ptr_name: None, ptr_at: 0, fixed: false, keep: false }
    }

    fn pointer(arg: usize, offset: usize, field: String, to: String, at: usize) -> Slot {
        // no bytes: the field holds its target's address, until a case gives it a number of its own
        Slot { arg, offset, kind: Some(Kind::Int), len: 4, min: None, max: None, default: Vec::new(), edges: Vec::new(), field: Some(field), ptr_to: None, ptr_name: Some(to), ptr_at: at, fixed: false, keep: false }
    }

    fn draw(&self, rng: &mut Rng) -> Vec<u8> {
        if self.ptr_name.is_some() || self.fixed {
            return self.default.clone();
        }
        match self.kind {
            None => (0..self.len).map(|_| rng.next() as u8).collect(),
            Some(k) if k.is_float() => {
                let (lo, hi) = (self.min.unwrap_or(-1000.0), self.max.unwrap_or(1000.0));
                from_f64(k, lo + (hi - lo) * rng.unit()).to_le_bytes()[..k.width()].to_vec()
            }
            Some(k) => {
                let full = match k {
                    Kind::Int => (i32::MIN as f64, i32::MAX as f64),
                    Kind::U16 => (0.0, 65535.0),
                    _ => (0.0, 255.0),
                };
                let (lo, hi) = (self.min.unwrap_or(full.0) as i128, self.max.unwrap_or(full.1) as i128);
                let span = (hi - lo + 1).max(1) as u128;
                let v = lo + (rng.next() as u128 % span) as i128;
                (v as i64 as u64).to_le_bytes()[..k.width()].to_vec()
            }
        }
    }
}

/// Everything the spec says, resolved.
struct Plan {
    convention: Convention,
    pops: u32,
    entry: u32,
    control_word: u16,
    mxcsr: u32,
    max_steps: u64,
    args: Vec<Arg>,
    slots: Vec<Slot>,
    captures: Vec<Capture>,
    pokes: Vec<(u32, Vec<u8>)>,
}

#[derive(Clone, Debug)]
enum Capture {
    Eax,
    Ecx,
    Edx,
    EdxEax,
    St0,
    Fpsw,
    Xmm0,
    Xmm0Lo32,
    Xmm0Lo64,
    Buffer(usize),
    Mem(u32, u32),
    /// The calls recording stubs received (all stubs, or one by index), in call order.
    Calls(Option<u32>),
}

fn plan(spec: &Spec, text: &str) -> Result<Plan, String> {
    check::check(spec, text)?;
    let convention = match spec.convention.as_str() {
        "cdecl" => Convention::Cdecl,
        "stdcall" => Convention::Stdcall,
        "thiscall" => Convention::Thiscall,
        "fastcall" => Convention::Fastcall,
        other => return Err(format!("no convention {other:?} (cdecl, stdcall, thiscall, fastcall)")),
    };
    let mut args = Vec::new();
    let mut slots = Vec::new();
    let mut stub_at: Vec<(String, u32)> = Vec::new();
    for (i, s) in spec.stubs.iter().flatten().enumerate() {
        stub_at.push((s.name.clone(), crate::fn_services::stub_address(s, i)?));
    }
    for (i, a) in spec.args.iter().enumerate() {
        let (kind, buffer) = match a.kind.as_str() {
            "in" => (ArgKind::In, true),
            "out" => (ArgKind::Out, true),
            "inout" => (ArgKind::InOut, true),
            "this" => (ArgKind::This, true),
            "global" => (ArgKind::Global, true),
            "heap" => (ArgKind::Heap, true),
            "dump" => (ArgKind::Dump, true),
            "ptr" => (ArgKind::Ptr, false),
            s => (ArgKind::Scalar(Kind::parse(s)?), false),
        };
        if kind == ArgKind::Ptr && a.to.is_none() {
            return Err(format!("arg {}: a ptr argument needs to (the argument whose address it holds)", a.name));
        }
        let st0 = a.reg.as_deref() == Some("st0");
        if st0 && !matches!(kind, ArgKind::Scalar(Kind::F32 | Kind::F64)) {
            return Err(format!("arg {}: reg st0 is for f32 and f64 arguments", a.name));
        }
        let xmm = match a.reg.as_deref() {
            Some(r) if r.starts_with("xmm") => {
                let n: usize = r[3..].parse().map_err(|_| format!("arg {}: no register {r:?}", a.name))?;
                if n > 7 || !matches!(kind, ArgKind::Scalar(Kind::F32 | Kind::F64)) {
                    return Err(format!("arg {}: reg {r} is for f32 and f64 arguments, xmm0 to xmm7", a.name));
                }
                Some(n)
            }
            _ => None,
        };
        let reg = match &a.reg {
            None => None,
            Some(_) if st0 || xmm.is_some() => None,
            Some(r) => {
                let reg = Reg::parse(r).ok_or_else(|| format!("arg {}: no register {r:?}", a.name))?;
                if matches!(kind, ArgKind::Scalar(Kind::F32 | Kind::F64)) {
                    return Err(format!("arg {}: a float argument in a register is not supported", a.name));
                }
                Some(reg)
            }
        };
        let fill = match &a.fill {
            Some(n) => n.get()? as u8,
            None if kind == ArgKind::Out => 0xCD,
            None => 0,
        };
        let size = if buffer { a.size.ok_or_else(|| format!("arg {}: a buffer needs size", a.name))? } else { 0 };
        match kind {
            ArgKind::Scalar(k) => slots.push(Slot::scalar(i, 0, k, Bounds { min: a.min.as_ref(), max: a.max.as_ref(), default: a.default.as_ref() }, None, EdgesSpec::mode(&a.edges)?)?),
            ArgKind::Ptr | ArgKind::Out => {}
            ArgKind::Dump if a.fields.is_empty() => {}
            _ if a.fields.is_empty() => slots.push(Slot::raw(i, size, fill, EdgesSpec::mode(&a.edges)?)),
            _ => {
                for f in &a.fields {
                    if f.kind == "stub" {
                        let to = f.to.as_deref().ok_or_else(|| format!("arg {}: stub field {} needs to (the stub's name)", a.name, f.name))?;
                        let at = stub_at.iter().find(|(n, _)| n == to).ok_or_else(|| format!("arg {}: field {}: no stub named {to:?}", a.name, f.name))?.1;
                        if f.offset + 4 > size {
                            return Err(format!("arg {}: field {} runs past the {size}-byte buffer", a.name, f.name));
                        }
                        slots.push(Slot::fixed_word(i, f.offset, f.name.clone(), at));
                        continue;
                    }
                    if f.kind == "ptr" {
                        let to = f.to.clone().ok_or_else(|| format!("arg {}: ptr field {} needs to", a.name, f.name))?;
                        if f.offset + 4 > size {
                            return Err(format!("arg {}: field {} runs past the {size}-byte buffer", a.name, f.name));
                        }
                        slots.push(Slot::pointer(i, f.offset, f.name.clone(), to, f.at.unwrap_or(0)));
                        continue;
                    }
                    let k = Kind::parse(&f.kind)?;
                    if f.offset + k.width() > size {
                        return Err(format!("arg {}: field {} runs past the {size}-byte buffer", a.name, f.name));
                    }
                    let mut slot = Slot::scalar(i, f.offset, k, Bounds { min: f.min.as_ref(), max: f.max.as_ref(), default: f.default.as_ref() }, Some(f.name.clone()), EdgesSpec::mode(&f.edges)?)?;
                    if kind == ArgKind::Dump && f.default.is_none() {
                        slot.default = Vec::new();
                        slot.keep = true;
                    }
                    slots.push(slot);
                }
            }
        }
        let address = match (&a.address, kind) {
            (Some(n), ArgKind::Global | ArgKind::Dump) => n.get()? as u32,
            (None, ArgKind::Global | ArgKind::Dump) => return Err(format!("arg {}: a {} needs address", a.name, a.kind)),
            _ => 0,
        };
        args.push(Arg { to: a.to.clone(), target: None, at: a.at.unwrap_or(0), name: a.name.clone(), kind, reg, st0, xmm, size, fill, address });
    }
    for i in 0..args.len() {
        if let Some(name) = args[i].to.clone() {
            let target = args.iter().position(|a| a.name == name).ok_or_else(|| format!("arg {}: points to {name:?}: no such argument", args[i].name))?;
            if matches!(args[target].kind, ArgKind::Scalar(_) | ArgKind::Global | ArgKind::Ptr) {
                return Err(format!("arg {}: points to {name:?}, which has no address of its own", args[i].name));
            }
            if args[i].at > args[target].size {
                return Err(format!("arg {}: points {} bytes into {name:?}, which has {} bytes", args[i].name, args[i].at, args[target].size));
            }
            args[i].target = Some(target);
        }
    }
    for slot in slots.iter_mut() {
        if let Some(name) = slot.ptr_name.clone() {
            let target = args.iter().position(|a| a.name == name).ok_or_else(|| format!("ptr field points to {name:?}: no such argument"))?;
            if matches!(args[target].kind, ArgKind::Scalar(_) | ArgKind::Global | ArgKind::Ptr) {
                return Err(format!("ptr field points to {name:?}, which has no pool address"));
            }
            if slot.ptr_at > args[target].size {
                return Err(format!("ptr field points {} bytes into {name:?}, which has {} bytes", slot.ptr_at, args[target].size));
            }
            slot.ptr_to = Some(target);
        }
    }
    let mut captures = Vec::new();
    for c in &spec.capture {
        captures.push(match c.as_str() {
            "eax" => Capture::Eax,
            "ecx" => Capture::Ecx,
            "edx" => Capture::Edx,
            "edx:eax" => Capture::EdxEax,
            "st0" => Capture::St0,
            "fpsw" => Capture::Fpsw,
            "xmm0" => Capture::Xmm0,
            "xmm0_lo32" => Capture::Xmm0Lo32,
            "xmm0_lo64" => Capture::Xmm0Lo64,
            "this" => Capture::Buffer(args.iter().position(|a| a.kind == ArgKind::This).ok_or("capture this: no `this` argument")?),
            s if s.starts_with("out:") => {
                let name = &s[4..];
                let i = args.iter().position(|a| a.name == name).ok_or_else(|| format!("capture {s}: no argument {name:?}"))?;
                if args[i].size == 0 {
                    return Err(format!("capture {s}: {name} is not a buffer"));
                }
                if matches!(args[i].kind, ArgKind::Global | ArgKind::Dump) { Capture::Mem(args[i].address, args[i].size as u32) } else { Capture::Buffer(i) }
            }
            "calls" => Capture::Calls(None),
            s if s.starts_with("calls:") => {
                let name = &s[6..];
                let i = stub_at.iter().position(|(n, _)| n == name).ok_or_else(|| format!("capture {s}: no stub named {name:?}"))?;
                Capture::Calls(Some(i as u32))
            }
            s if s.starts_with("mem:") => {
                let rest: Vec<&str> = s[4..].split(':').collect();
                if rest.len() != 2 {
                    return Err(format!("capture {s}: want mem:<address>:<length>"));
                }
                Capture::Mem(parse_u64(rest[0])? as u32, parse_u64(rest[1])? as u32)
            }
            other => return Err(format!("no capture {other:?}")),
        });
    }
    let stack_bytes: u32 = {
        let regs = register_args(convention, &args);
        args.iter().enumerate().filter(|(i, a)| regs[*i].is_none() && !a.st0 && a.xmm.is_none() && !matches!(a.kind, ArgKind::Global | ArgKind::Heap | ArgKind::Dump)).map(|(_, a)| arg_width(a) as u32).sum()
    };
    let pops = spec.pops.unwrap_or(if convention == Convention::Cdecl { 0 } else { stack_bytes });
    let mut pokes = Vec::new();
    for p in &spec.poke {
        pokes.push((p.address.get()? as u32, mercs2_formats::fn_vectors::decode_hex(&p.bytes)?));
    }
    Ok(Plan {
        convention,
        pops,
        entry: spec.function.get()? as u32,
        control_word: spec.fpu_cw.get()? as u16,
        mxcsr: spec.mxcsr.as_ref().map_or(Ok(0x1F80), |n| n.get().map(|v| v as u32))?,
        max_steps: spec.max_steps.unwrap_or(100_000),
        args,
        slots,
        captures,
        pokes,
    })
}

fn arg_width(a: &Arg) -> usize {
    match a.kind {
        ArgKind::Scalar(k) => k.width(),
        _ => 4,
    }
}

/// The register each argument travels in, by the convention and its own `reg`.
fn register_args(convention: Convention, args: &[Arg]) -> Vec<Option<Reg>> {
    let mut out: Vec<Option<Reg>> = args.iter().map(|a| a.reg).collect();
    let free: &[Reg] = match convention {
        Convention::Thiscall => &[Reg::Ecx],
        Convention::Fastcall => &[Reg::Ecx, Reg::Edx],
        _ => &[],
    };
    let mut free = free.iter().filter(|r| !args.iter().any(|a| a.reg == Some(**r)));
    for (i, a) in args.iter().enumerate() {
        if out[i].is_none() && arg_width(a) == 4 && !a.st0 && a.xmm.is_none() && !matches!(a.kind, ArgKind::Global | ArgKind::Heap | ArgKind::Dump) {
            if let Some(r) = free.next() {
                out[i] = Some(*r);
            }
        }
    }
    out
}

/// One case: a value per slot.
type Case = Vec<Vec<u8>>;

fn generate(plan: &Plan, g: &Generate) -> Vec<Case> {
    let mut out: Vec<Case> = Vec::new();
    let defaults: Case = plan.slots.iter().map(|s| s.default.clone()).collect();
    if g.edges != Some(false) {
        for (i, s) in plan.slots.iter().enumerate() {
            for e in s.edges.iter() {
                let mut c = defaults.clone();
                c[i] = e.clone();
                out.push(c);
            }
        }
        let longest = plan.slots.iter().map(|s| s.edges.len()).max().unwrap_or(0);
        for k in 0..longest {
            out.push(plan.slots.iter().map(|s| if s.edges.is_empty() { s.default.clone() } else { s.edges[k % s.edges.len()].clone() }).collect());
        }
    }
    let mut rng = Rng(g.seed.unwrap_or(1));
    for _ in 0..g.count.unwrap_or(0) {
        out.push(plan.slots.iter().map(|s| s.draw(&mut rng)).collect());
    }
    out
}

/// An explicit case's values onto the slots; `None` marks a NULL pointer for that argument.
struct Explicit {
    values: Case,
    null: Vec<bool>,
}

fn explicit(plan: &Plan, row: &Value, n: usize, text: &str) -> Result<Explicit, String> {
    let case = [Seg::Key("cases"), Seg::Index(n)];
    let fail = |message: String| at_line(text, &case, message);
    // A list gives the call's arguments in order (out, global and heap arguments take none); a map gives
    // any argument by name and leaves the rest at their defaults.
    let positional: Vec<usize> = (0..plan.args.len()).filter(|i| !matches!(plan.args[*i].kind, ArgKind::Out | ArgKind::Global | ArgKind::Heap | ArgKind::Dump)).collect();
    let given: Vec<(usize, Seg, &Value)> = match row {
        Value::Sequence(list) => {
            if list.len() != positional.len() {
                return Err(fail(format!("case {n}: {} values for {} arguments (out, global and heap arguments take none in a list)", list.len(), positional.len())));
            }
            positional.iter().copied().zip(list.iter()).enumerate().map(|(i, (ai, v))| (ai, Seg::Index(i), v)).collect()
        }
        Value::Mapping(m) => {
            let mut v = Vec::new();
            for (k, val) in m {
                let name = k.as_str().ok_or_else(|| fail(format!("case {n}: argument name {k:?}")))?;
                let ai = plan.args.iter().position(|a| a.name == name).ok_or_else(|| fail(format!("case {n}: no argument {name:?}")))?;
                if plan.args[ai].kind == ArgKind::Out {
                    return Err(fail(format!("case {n}: {name} is an out argument")));
                }
                v.push((ai, Seg::Key(name), val));
            }
            v
        }
        other => return Err(fail(format!("case {n}: a list or a map, not {other:?}"))),
    };
    let mut values: Case = plan.slots.iter().map(|s| s.default.clone()).collect();
    let mut null = vec![false; plan.args.len()];
    for (ai, seg, v) in given {
        let fail = |message: String| at_line(text, &[case[0], case[1], seg], message);
        let arg = &plan.args[ai].name;
        let arg_slots: Vec<usize> = (0..plan.slots.len()).filter(|s| plan.slots[*s].arg == ai).collect();
        if matches!(v, Value::Null) {
            match plan.args[ai].kind {
                ArgKind::Scalar(_) => return Err(fail(format!("case {n}: null for scalar {arg}"))),
                ArgKind::Dump => return Err(fail(format!("case {n}: {arg} is a range of the dump: it cannot be null"))),
                ArgKind::Global => return Err(fail(format!("case {n}: {arg} is a global, written at its address: it cannot be null"))),
                _ => {}
            }
            null[ai] = true;
            continue;
        }
        match plan.args[ai].kind {
            ArgKind::Ptr => return Err(fail(format!("case {n} {arg}: a ptr argument takes null (or nothing)"))),
            ArgKind::Scalar(k) => values[arg_slots[0]] = scalar_bytes(k, v).map_err(|e| fail(format!("case {n} {arg}: {e}")))?,
            _ => match v {
                Value::String(h) => {
                    let b = mercs2_formats::fn_vectors::decode_hex(h).map_err(|e| fail(format!("case {n} {arg}: {e}")))?;
                    if b.len() != plan.args[ai].size {
                        return Err(fail(format!("case {n} {arg}: {} bytes for a {}-byte buffer", b.len(), plan.args[ai].size)));
                    }
                    if arg_slots.len() == 1 && plan.slots[arg_slots[0]].kind.is_none() {
                        values[arg_slots[0]] = b;
                    } else {
                        return Err(fail(format!("case {n} {arg}: a hex string needs a buffer without fields")));
                    }
                }
                Value::Mapping(m) => {
                    for (k, fv) in m {
                        let key = k.as_str().ok_or_else(|| fail(format!("case {n}: field name {k:?}")))?;
                        let fail = |message: String| at_line(text, &[case[0], case[1], seg, Seg::Key(key)], message);
                        let si = arg_slots
                            .iter()
                            .copied()
                            .find(|s| plan.slots[*s].field.as_deref() == Some(key))
                            .ok_or_else(|| fail(format!("case {n} {arg}: no field {key:?}")))?;
                        let slot = &plan.slots[si];
                        // a `ptr` or `stub` field takes a number in place of the address it holds: null is 0
                        values[si] = if (slot.ptr_name.is_some() || slot.fixed) && matches!(fv, Value::Null) {
                            vec![0; 4]
                        } else {
                            scalar_bytes(slot.kind.expect("a field has a kind"), fv).map_err(|e| fail(format!("case {n} {key}: {e}")))?
                        };
                    }
                }
                other => return Err(fail(format!("case {n} {arg}: {other:?}"))),
            },
        }
    }
    Ok(Explicit { values, null })
}

/// The bytes of buffer arg `ai` for a case.
fn buffer_bytes(plan: &Plan, ai: usize, values: &Case, addr: &[u32]) -> Vec<u8> {
    let a = &plan.args[ai];
    let mut b = vec![a.fill; a.size];
    for (si, s) in plan.slots.iter().enumerate().filter(|(_, s)| s.arg == ai) {
        match s.ptr_to {
            Some(t) if values[si].is_empty() => {
                let to = if addr[t] == 0 { 0 } else { addr[t] + s.ptr_at as u32 };
                b[s.offset..s.offset + 4].copy_from_slice(&to.to_le_bytes())
            }
            _ => b[s.offset..s.offset + s.len].copy_from_slice(&values[si]),
        }
    }
    b
}

fn sanitize(s: &str) -> String {
    s.replace(['\t', '\n', '\r'], " ")
}

/// Run one case and format its row.
fn run_case(plan: &Plan, machine: &mut Machine, index: usize, ex: &Explicit, maps: &[MapData], named: &[(NamedWord, usize)]) -> Result<(String, Vec<String>, Vec<Mark>), String> {
    let regs = register_args(plan.convention, &plan.args);
    let mut reg_values = Vec::new();
    let mut stack = Vec::new();
    let mut buffers: Vec<(u32, Vec<u8>)> = Vec::new();
    let mut buffer_addr: Vec<u32> = vec![0; plan.args.len()];
    let mut pokes = plan.pokes.clone();
    let mut inputs: Vec<String> = Vec::new();
    let mut st0: Option<Vec<u8>> = None;
    let mut xmm: Vec<(usize, [u8; 16])> = Vec::new();
    let mut next = POOL_BASE + 0x100;
    for (i, a) in plan.args.iter().enumerate() {
        if matches!(a.kind, ArgKind::In | ArgKind::Out | ArgKind::InOut | ArgKind::This | ArgKind::Heap) && !ex.null[i] {
            buffer_addr[i] = next;
            next = (next + a.size as u32 + 0x100 + 0xF) & !0xF;
        }
        if a.kind == ArgKind::Dump {
            buffer_addr[i] = a.address;
        }
    }
    let mut thread_words = Vec::new();
    for (w, ai) in named {
        let base = buffer_addr[*ai];
        thread_words.push((w.table, w.index, if base == 0 { 0 } else { base + w.add }));
    }
    for (i, a) in plan.args.iter().enumerate() {
        let word: Vec<u8> = match a.kind {
            ArgKind::Dump => {
                let map = maps.iter().find(|m| m.name == a.name).ok_or_else(|| format!("no dump range {}", a.name))?;
                let mut shown = String::new();
                for (si, s) in plan.slots.iter().enumerate().filter(|(_, s)| s.arg == i) {
                    let at = a.address + s.offset as u32;
                    let value: Vec<u8> = match s.ptr_to {
                        _ if !ex.values[si].is_empty() => ex.values[si].clone(),
                        Some(t) => {
                            let to = if buffer_addr[t] == 0 { 0 } else { buffer_addr[t] + s.ptr_at as u32 };
                            to.to_le_bytes().to_vec()
                        }
                        None => map.bytes_at(at, s.len as u32).ok_or_else(|| format!("dump range {}: field {} at 0x{at:08X} is on a page the dump did not capture", a.name, s.field.as_deref().unwrap_or("?")))?,
                    };
                    if s.ptr_to.is_some() || !ex.values[si].is_empty() {
                        pokes.push((at, value.clone()));
                    }
                    shown.push_str(&encode_hex(&value));
                }
                inputs.push(shown);
                continue;
            }
            ArgKind::Ptr => {
                let t = a.target.expect("a ptr argument has its target");
                let to = if ex.null[i] || buffer_addr[t] == 0 { 0 } else { buffer_addr[t] + a.at as u32 };
                inputs.push(encode_hex(&to.to_le_bytes()));
                to.to_le_bytes().to_vec()
            }
            ArgKind::Scalar(_) => {
                let si = plan.slots.iter().position(|s| s.arg == i).expect("a scalar has its slot");
                let v = ex.values[si].clone();
                inputs.push(encode_hex(&v));
                v
            }
            ArgKind::Global => {
                let bytes = buffer_bytes(plan, i, &ex.values, &buffer_addr);
                inputs.push(encode_hex(&bytes));
                pokes.push((a.address, bytes));
                continue;
            }
            ArgKind::Heap => {
                let bytes = buffer_bytes(plan, i, &ex.values, &buffer_addr);
                inputs.push(if ex.null[i] { "null".into() } else { encode_hex(&bytes) });
                if !ex.null[i] {
                    buffers.push((buffer_addr[i], bytes));
                }
                continue;
            }
            _ => {
                let bytes = buffer_bytes(plan, i, &ex.values, &buffer_addr);
                if ex.null[i] {
                    inputs.push("null".into());
                    0u32.to_le_bytes().to_vec()
                } else {
                    inputs.push(if a.kind == ArgKind::Out { String::new() } else { encode_hex(&bytes) });
                    let addr = buffer_addr[i];
                    buffers.push((addr, bytes));
                    addr.to_le_bytes().to_vec()
                }
            }
        };
        if a.st0 {
            st0 = Some(word);
            continue;
        }
        if let Some(n) = a.xmm {
            let mut v = [0u8; 16];
            v[..word.len()].copy_from_slice(&word);
            xmm.push((n, v));
            continue;
        }
        match regs[i] {
            Some(r) => {
                let mut w = [0u8; 4];
                w.copy_from_slice(&word[..4]);
                reg_values.push((r, u32::from_le_bytes(w)));
            }
            None => stack.extend_from_slice(&word),
        }
    }
    let mut watch = Vec::new();
    for c in &plan.captures {
        match c {
            Capture::Buffer(i) => watch.push((buffer_addr[*i], plan.args[*i].size as u32)),
            Capture::Mem(a, n) => watch.push((*a, *n)),
            _ => {}
        }
    }
    let run = machine.run(&Setup { entry: plan.entry, regs: reg_values, stack, buffers, control_word: plan.control_word, max_steps: plan.max_steps, watch, pokes, st0, xmm, mxcsr: plan.mxcsr, thread_words })?;
    let (end, detail) = classify(plan, &run);
    let outputs = if matches!(end, End::Returned | End::BadStack) { outputs(plan, &run) } else { "-".to_string() };
    let inputs = if inputs.is_empty() { "-".to_string() } else { inputs.join(",") };
    Ok((format!("{index}\t{}\t{}\t{inputs}\t{outputs}\n", end.name(), sanitize(&detail)), run.via, run.marks))
}

fn classify(plan: &Plan, run: &Run) -> (End, String) {
    match &run.stop {
        Stop::Fault(t) => (End::Fault, t.clone()),
        Stop::Left { target, import, from } => (End::Left, format!("0x{target:08X} {} from 0x{from:08X}", import.as_deref().unwrap_or("not in the import table"))),
        Stop::Limit => (End::Limit, format!("{} instructions", plan.max_steps)),
        Stop::Returned => {
            let delta = run.esp.wrapping_sub(STACK_TOP);
            let want = 4 + plan.pops;
            if delta == want {
                (End::Returned, "-".into())
            } else {
                (End::BadStack, format!("esp +{delta}, {:?} leaves +{want}", plan.convention))
            }
        }
    }
}

fn outputs(plan: &Plan, run: &Run) -> String {
    let mut mem = run.memory.iter();
    let parts: Vec<String> = plan
        .captures
        .iter()
        .map(|c| match c {
            Capture::Eax => encode_hex(&run.eax.to_le_bytes()),
            Capture::Ecx => encode_hex(&run.ecx.to_le_bytes()),
            Capture::Edx => encode_hex(&run.edx.to_le_bytes()),
            Capture::EdxEax => encode_hex(&[run.eax.to_le_bytes(), run.edx.to_le_bytes()].concat()),
            Capture::St0 => encode_hex(&run.st0),
            Capture::Fpsw => encode_hex(&run.fpsw.to_le_bytes()),
            Capture::Xmm0 => encode_hex(&run.xmm0),
            Capture::Xmm0Lo32 => encode_hex(&run.xmm0[..4]),
            Capture::Xmm0Lo64 => encode_hex(&run.xmm0[..8]),
            Capture::Buffer(_) | Capture::Mem(..) => encode_hex(mem.next().expect("a watched range per memory capture")),
            Capture::Calls(only) => {
                let calls: Vec<&crate::fn_services::Call> = run.calls.iter().filter(|c| only.is_none_or(|i| c.stub == i)).collect();
                let mut b = (calls.len() as u32).to_le_bytes().to_vec();
                for c in calls {
                    c.encode(&mut b);
                }
                encode_hex(&b)
            }
        })
        .collect();
    parts.join(",")
}

fn sha256_hex(b: &[u8]) -> String {
    encode_hex(&Sha256::digest(b))
}

/// Everything `fn-vectors` writes, for a spec's text; the image comes from `default_image` unless the spec names one.
pub fn vectors_text(spec_text: &str, spec_dir: &Path, default_image: Option<&Path>, dump: Option<&Path>) -> Result<(String, Counts), String> {
    let spec: Spec = serde_norway::from_str(spec_text).map_err(|e| format!("spec: {e}"))?;
    let (image_path, layout): (PathBuf, String) = match (&spec.image, default_image) {
        (Some(i), _) => (spec_dir.join(&i.path), i.layout.clone().unwrap_or_else(|| "pe".into())),
        (None, Some(p)) => (p.to_path_buf(), "pe".into()),
        (None, None) => return Err("no image: give --image or an image: in the spec".into()),
    };
    let image_bytes = std::fs::read(&image_path).map_err(|e| format!("read {}: {e}", image_path.display()))?;
    let image = match layout.as_str() {
        "pe" => MappedImage::pe(&image_bytes)?,
        "raw" => MappedImage::raw(0x0040_0000, &image_bytes),
        other => return Err(format!("image layout {other:?}: pe or raw")),
    };
    vectors_for(&spec, spec_text, &image, &sha256_hex(&image_bytes), &layout, &Ctx { spec_dir, dump })
}

/// The vectors file for a spec's text on a machine the caller already built (the image comes from the machine;
/// `image_sha` and `layout` only go in the header). `fn-spec` runs its drafts through this.
pub(crate) fn vectors_on(spec_text: &str, machine: &mut Machine, image_sha: &str, layout: &str, ctx: &Ctx) -> Result<(String, Counts), String> {
    let spec: Spec = serde_norway::from_str(spec_text).map_err(|e| format!("spec: {e}"))?;
    let plan = plan(&spec, spec_text)?;
    text_for(&spec, spec_text, &plan, machine, image_sha, layout, ctx)
}

pub(crate) fn sha256_of(b: &[u8]) -> String {
    sha256_hex(b)
}

fn vectors_for(spec: &Spec, spec_text: &str, image: &MappedImage, image_sha: &str, layout: &str, ctx: &Ctx) -> Result<(String, Counts), String> {
    let plan = plan(spec, spec_text)?;
    let mut machine = Machine::new(image)?;
    text_for(spec, spec_text, &plan, &mut machine, image_sha, layout, ctx)
}

/// How many cases ended each way.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub returned: usize,
    pub badstack: usize,
    pub fault: usize,
    pub left: usize,
    pub limit: usize,
}

fn text_for(spec: &Spec, spec_text: &str, plan: &Plan, machine: &mut Machine, image_sha: &str, layout: &str, ctx: &Ctx) -> Result<(String, Counts), String> {
    let facts_imports: Vec<(u32, u32, String)> = machine.import_table();
    let facts = ImageFacts { imports: &facts_imports, securom: machine.securom() };
    let services = crate::fn_services::build(&spec.service_keys()?, &facts, ctx)?;
    let mut prepared = Prepared { header: services.as_ref().map(|s| s.header.clone()).unwrap_or_default(), maps: services.as_ref().map(|s| s.dump_maps.clone()).unwrap_or_default(), named: Vec::new() };
    for w in services.as_ref().map(|s| s.named.clone()).unwrap_or_default() {
        let ai = plan.args.iter().position(|a| a.name == w.name).ok_or_else(|| format!("thread word {:?}: no argument named {:?}", w, w.name))?;
        if matches!(plan.args[ai].kind, ArgKind::Scalar(_) | ArgKind::Global | ArgKind::Ptr) {
            return Err(format!("thread word {:?}: {:?} has no address of its own", w, w.name));
        }
        prepared.named.push((w, ai));
    }
    // before the stubs are put over the image: a stub standing at a function of the exe is checked against that function
    prepared.header.extend(check_stubs(spec, machine)?);
    machine.configure(services)?;
    machine.enable_marks()?;
    let result = text_inner(spec, spec_text, plan, machine, (image_sha, layout), &prepared);
    machine.configure(None)?;
    result
}

/// What the tool can know about each recording stub's argument count, as the `# stub_args:` header lines: a stub that stands at
/// the address of a function of the image is checked against that function's own `ret` (the bytes it pops must be the bytes the
/// stub pops, and for a callee-cleans convention the declared stack arguments), and a mismatch refuses the spec. Where the stub
/// is a vtable slot or any address with no function of the image behind it, or a caller-cleans function whose plain `ret` says
/// nothing about how many arguments its callers push, nothing in the exe tells the count: the line says `unchecked` and why.
fn check_stubs(spec: &Spec, machine: &Machine) -> Result<Vec<String>, String> {
    let read = |a: u32, n: usize| machine.image_bytes(a, n);
    let ret_text = |n: u32| if n == 0 { "a plain `ret`".to_string() } else { format!("`ret {n}`") };
    let mut lines = Vec::new();
    for (i, s) in spec.stubs.iter().flatten().enumerate() {
        let at = crate::fn_services::stub_address(s, i)?;
        let (pops, stack) = crate::fn_services::stub_declared_bytes(s, i)?;
        let unchecked = |why: String| format!("stub_args: {i} {} unchecked {}", s.name, sanitize(&why));
        if read(at, 1).is_none() {
            lines.push(unchecked(format!("no function of the image stands at 0x{at:08x} (a vtable slot or a harness address): the argument count is the spec author's word, and a call that pushed another number of arguments is not detected")));
            continue;
        }
        match crate::fn_services::function_pops(&read, at) {
            Err(why) => lines.push(unchecked(format!("the exe's code at 0x{at:08x} does not settle it: {why}"))),
            Ok(ret) if ret != pops => {
                return Err(format!(
                    "stub {} at 0x{at:08x}: the spec declares a stub that pops {pops} bytes ({}, {} stack arguments), but the function of the image at that address returns with {}",
                    s.name,
                    s.convention,
                    stack / 4,
                    ret_text(ret)
                ));
            }
            Ok(ret) if s.convention != "cdecl" && stack != ret => {
                return Err(format!("stub {} at 0x{at:08x}: the spec declares {} bytes of stack arguments, but the function of the image at that address returns with {}", s.name, stack, ret_text(ret)));
            }
            Ok(_) if s.convention == "cdecl" => lines.push(unchecked(format!("cdecl: the caller cleans the stack, so the plain `ret` of the function at 0x{at:08x} does not say how many arguments its callers push"))),
            Ok(ret) => lines.push(format!("stub_args: {i} {} checked ret={ret} at=0x{at:08x}", s.name)),
        }
    }
    Ok(lines)
}

/// What the services of a spec give the cases: header lines, mapped dump ranges, thread words named by buffer.
struct Prepared {
    header: Vec<String>,
    maps: Vec<MapData>,
    named: Vec<(NamedWord, usize)>,
}

fn text_inner(spec: &Spec, spec_text: &str, plan: &Plan, machine: &mut Machine, (image_sha, layout): (&str, &str), prepared: &Prepared) -> Result<(String, Counts), String> {
    let (services_header, maps, named) = (&prepared.header[..], &prepared.maps[..], &prepared.named[..]);
    let mut cases: Vec<Explicit> = Vec::new();
    for (n, row) in spec.cases.iter().enumerate() {
        cases.push(explicit(plan, row, n, spec_text)?);
    }
    if let Some(g) = &spec.generate {
        for values in generate(plan, g) {
            cases.push(Explicit { values, null: vec![false; plan.args.len()] });
        }
    }
    if cases.is_empty() {
        return Err("the spec has no cases and no generate".into());
    }
    let mut seen = HashSet::new();
    cases.retain(|c| seen.insert((c.values.clone(), c.null.clone())));
    let arg_list: Vec<String> = plan
        .args
        .iter()
        .map(|a| {
            let kind = match a.kind {
                ArgKind::Scalar(k) => format!("{k:?}").to_lowercase(),
                ArgKind::In => format!("in{}", a.size),
                ArgKind::Out => format!("out{}", a.size),
                ArgKind::InOut => format!("inout{}", a.size),
                ArgKind::This => format!("this{}", a.size),
                ArgKind::Global => format!("global{}@0x{:08x}", a.size, a.address),
                ArgKind::Heap => format!("heap{}", a.size),
                ArgKind::Dump => format!("dump{}@0x{:08x}", a.size, a.address),
                ArgKind::Ptr => format!("ptr->{}+0x{:x}", a.to.as_deref().unwrap_or("?"), a.at),
            };
            format!("{}:{kind}", a.name)
        })
        .collect();
    let mut out = String::new();
    out.push_str(&format!("# fn-vectors: {FORMAT}\n"));
    out.push_str(&format!("# tool: mercs2_probe {}\n", env!("CARGO_PKG_VERSION")));
    out.push_str(&format!("# image_sha256: {image_sha}\n# image_layout: {layout}\n"));
    out.push_str(&format!("# function: 0x{:08x}\n", plan.entry));
    if let Some(n) = &spec.name {
        out.push_str(&format!("# name: {}\n", sanitize(n)));
    }
    out.push_str(&format!("# spec_sha256: {}\n", sha256_hex(spec_text.as_bytes())));
    out.push_str(&format!("# convention: {}\n# pops: {}\n# fpu_cw: 0x{:04x}\n# mxcsr: 0x{:04x}\n", spec.convention, plan.pops, plan.control_word, plan.mxcsr));
    out.push_str(&format!("# args: {}\n# captures: {}\n# cases: {}\n", arg_list.join(","), spec.capture.join(","), cases.len()));
    let mut counts = Counts::default();
    let mut rows = String::new();
    let mut via: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    let mut nan: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    for (i, c) in cases.iter().enumerate() {
        let (row, case_via, marks) = run_case(plan, machine, i, c, maps, named)?;
        let end = row.split('\t').nth(1).unwrap_or("");
        match End::parse(end)? {
            End::Returned => counts.returned += 1,
            End::BadStack => counts.badstack += 1,
            End::Fault => counts.fault += 1,
            End::Left => counts.left += 1,
            End::Limit => counts.limit += 1,
        }
        for v in case_via {
            via.entry(sanitize(&v)).or_default().push(i as u32);
        }
        for m in marks {
            nan.entry(format!("{}@0x{:08x}", m.kind.name(), m.at)).or_default().push(i as u32);
        }
        rows.push_str(&row);
    }
    if spec.capture.iter().any(|c| c == "fpsw") {
        out.push_str("# fpsw: emulator (the x87 exception flags and condition codes are QEMU's, not a processor's: a port test must not compare them as the exe's values)\n");
    }
    for h in services_header {
        out.push_str(&format!("# {h}\n"));
    }
    for (what, list) in &via {
        out.push_str(&format!("# via: {} | {what}\n", case_list(list)));
    }
    for (what, list) in &nan {
        out.push_str(&format!("# nan: {} | {what}\n", case_list(list)));
    }
    out.push_str(&rows);
    Ok((out, counts))
}

/// `fn-vectors <spec.yaml> --image <path> [--out <path>]`.
pub fn run(args: &[String]) -> Result<(), String> {
    let mut spec_path = None;
    let mut image = None;
    let mut out = None;
    let mut dump = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--image" => image = Some(PathBuf::from(it.next().ok_or("--image needs a path")?)),
            "--dump" => dump = Some(PathBuf::from(it.next().ok_or("--dump needs a path")?)),
            "--out" => out = Some(PathBuf::from(it.next().ok_or("--out needs a path")?)),
            s if s.starts_with("--") => return Err(format!("no option {s}; {USAGE}")),
            s if spec_path.is_none() => spec_path = Some(PathBuf::from(s)),
            _ => return Err(USAGE.into()),
        }
    }
    let spec_path = spec_path.ok_or(USAGE)?;
    let spec_text = std::fs::read_to_string(&spec_path).map_err(|e| format!("read {}: {e}", spec_path.display()))?;
    let dir = spec_path.parent().map(Path::to_path_buf).unwrap_or_default();
    let started = std::time::Instant::now();
    let (text, counts) = vectors_text(&spec_text, &dir, image.as_deref(), dump.as_deref())?;
    let elapsed = started.elapsed();
    match out {
        Some(p) => std::fs::write(&p, &text).map_err(|e| format!("write {}: {e}", p.display()))?,
        None => print!("{text}"),
    }
    eprintln!(
        "[fn-vectors] returned {} badstack {} fault {} left {} limit {} in {:.2?}",
        counts.returned, counts.badstack, counts.fault, counts.left, counts.limit, elapsed
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fn_emu::fixture;
    use mercs2_formats::fn_vectors::{MarkKind, Vectors};

    fn run_spec(text: &str) -> (String, Counts) {
        let spec: Spec = serde_norway::from_str(text).expect("spec");
        vectors_for(&spec, text, &fixture::image(), "00", "raw", &Ctx { spec_dir: Path::new("."), dump: None }).expect("vectors")
    }

    const ADD: &str = "function: 0x00401000\nconvention: cdecl\nfpu_cw: 0x027F\nargs: [{name: a, kind: int}, {name: b, kind: int}]\ncapture: [eax]\ncases: [[40, 2], [-1, 1]]\ngenerate: {seed: 5, count: 20}\n";

    #[test]
    fn integer_add_is_written_and_read_back() {
        let (text, counts) = run_spec(ADD);
        let v = Vectors::parse(&text).expect("parse");
        assert_eq!(v.header("function"), Some("0x00401000"));
        assert_eq!(counts.returned, v.cases.len());
        assert_eq!(v.cases[0].output_u32(0), 42);
        assert_eq!(v.cases[1].output_u32(0), 0);
        for c in &v.cases {
            assert_eq!(c.output_u32(0), c.input_u32(0).wrapping_add(c.input_u32(1)), "case {}", c.index);
        }
        assert!(v.cases.len() > 20, "edge cases come with the draws: {}", v.cases.len());
    }

    #[test]
    fn the_same_spec_gives_a_byte_identical_file() {
        assert_eq!(run_spec(ADD).0, run_spec(ADD).0);
        let other = ADD.replace("seed: 5", "seed: 6");
        assert_ne!(run_spec(ADD).0, run_spec(&other).0);
    }

    #[test]
    fn the_control_word_is_in_the_header_and_moves_the_low_bits() {
        let spec = |cw: &str| format!("function: 0x00401020\nconvention: cdecl\nfpu_cw: {cw}\nargs: [{{name: a, kind: f32}}, {{name: b, kind: f32}}]\ncapture: [st0]\ncases: [[1.2345679, 3.1415927]]\n");
        let (a, _) = run_spec(&spec("0x027F"));
        let (b, _) = run_spec(&spec("0x037F"));
        assert!(a.contains("# fpu_cw: 0x027f"));
        let (va, vb) = (Vectors::parse(&a).unwrap(), Vectors::parse(&b).unwrap());
        assert_ne!(va.cases[0].outputs, vb.cases[0].outputs);
    }

    #[test]
    fn a_function_writing_through_a_pointer_is_captured() {
        let text = "function: 0x00401040\nconvention: cdecl\nfpu_cw: 0x027F\nargs: [{name: p, kind: out, size: 4}, {name: v, kind: int}]\ncapture: [\"out:p\", \"mem:0x00402004:4\"]\ncases: [[0x12345678]]\n";
        let v = Vectors::parse(&run_spec(text).0).unwrap();
        assert_eq!(v.cases[0].outputs[0], 0x1234_5678u32.to_le_bytes());
        assert_eq!(v.cases[0].outputs[1], 0x1234_5678u32.to_le_bytes());
    }

    #[test]
    fn a_fault_a_departure_and_a_limit_each_get_a_row() {
        let fault = "function: 0x00401060\nconvention: cdecl\nfpu_cw: 0x027F\nargs: [{name: p, kind: int}]\ncapture: [eax]\ncases: [[16]]\n";
        let (t, c) = run_spec(fault);
        assert_eq!((c.fault, c.returned), (1, 0), "{t}");
        let leave = "function: 0x00401080\nconvention: cdecl\nfpu_cw: 0x027F\nargs: []\ncapture: [eax]\ncases: [[]]\n";
        let (t, c) = run_spec(leave);
        assert_eq!(c.left, 1, "{t}");
        assert!(t.contains("kernel32.dll!Sleep"), "{t}");
        let spin = "function: 0x004010C0\nconvention: cdecl\nfpu_cw: 0x027F\nmax_steps: 50\nargs: []\ncapture: [eax]\ncases: [[]]\n";
        assert_eq!(run_spec(spin).1.limit, 1);
    }

    #[test]
    fn a_wrong_convention_is_a_badstack_row() {
        let stdcall = |conv: &str| format!("function: 0x004010A0\nconvention: {conv}\nfpu_cw: 0x027F\nargs: [{{name: a, kind: int}}, {{name: b, kind: int}}]\ncapture: [eax]\ncases: [[50, 8]]\n");
        let (_, right) = run_spec(&stdcall("stdcall"));
        assert_eq!((right.returned, right.badstack), (1, 0));
        let (t, wrong) = run_spec(&stdcall("cdecl"));
        assert_eq!((wrong.returned, wrong.badstack), (0, 1), "{t}");
        assert!(t.contains("esp +12, Cdecl leaves +4"), "{t}");
    }

    #[test]
    fn edge_values_cover_float_special_cases_unless_switched_off() {
        let base = "function: 0x00401020\nconvention: cdecl\nfpu_cw: 0x027F\nargs: [{name: a, kind: f32}, {name: b, kind: f32}]\ncapture: [st0]\n";
        let (t, c) = run_spec(&format!("{base}generate: {{seed: 1, count: 0}}\n"));
        let v = Vectors::parse(&t).unwrap();
        let ins: Vec<u32> = v.cases.iter().map(|c| c.input_u32(0)).collect();
        for want in [0x8000_0000u32, 0x0000_0001, 0x7F80_0000, 0x7FC0_0000] {
            assert!(ins.contains(&want), "edge {want:#x}");
        }
        assert_eq!(c.returned + c.badstack + c.fault + c.left + c.limit, v.cases.len());
        let (_, c) = run_spec(&format!("{base}generate: {{seed: 1, count: 3, edges: false}}\n"));
        assert_eq!(c.returned, 3);
    }

    #[test]
    fn a_global_an_x87_argument_and_a_pointer_field_reach_the_function() {
        let global = "function: 0x004010E0\nconvention: cdecl\nfpu_cw: 0x027F\nargs: [{name: g, kind: global, address: 0x00402008, size: 4}]\ncapture: [eax]\ncases: [{g: \"78563412\"}]\n";
        assert_eq!(Vectors::parse(&run_spec(global).0).unwrap().cases[0].output_u32(0), 0x1234_5678);
        let st0 = "function: 0x00401100\nconvention: cdecl\nfpu_cw: 0x027F\nargs: [{name: x, kind: f64, reg: st0}]\ncapture: [st0]\ncases: [[1.5]]\n";
        let v = Vectors::parse(&run_spec(st0).0).unwrap();
        let mut want = [0u8; 10];
        want[..8].copy_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0xC0]);
        want[8..].copy_from_slice(&[0x00, 0x40]);
        assert_eq!(v.cases[0].outputs[0], want, "1.5 doubled is 3.0 in extended precision");
        // FAULT reads the dword a pointer names: the object's first field is a pointer to the heap.
        let ptr = "function: 0x00401060\nconvention: cdecl\nfpu_cw: 0x027F\nargs: [{name: obj, kind: in, size: 8, fields: [{name: p, offset: 0, kind: ptr, to: heap}]}, {name: heap, kind: heap, size: 16, fill: 0x5A}]\ncapture: [eax]\ncases: [{}]\n";
        let (t, c) = run_spec(ptr);
        assert_eq!(c.returned, 1, "{t}");
        assert_eq!(Vectors::parse(&t).unwrap().cases[0].output_u32(0), 0x0E00_0210, "the heap object sits after the 8-byte object, 0x100 and an alignment on: {t}");
    }

    fn spec_at(function: u32, extra: &str, args: &str, capture: &str, cases: &str) -> String {
        format!("function: 0x{function:08x}\nconvention: cdecl\nfpu_cw: 0x027F\n{extra}args: [{args}]\ncapture: [{capture}]\ncases: {cases}\n")
    }

    #[test]
    fn a_call_through_a_modelled_import_returns_and_the_row_says_so() {
        use crate::fn_emu::fixture::*;
        let plain = spec_at(CS_CALL, "", "", "eax", "[[]]");
        let (t, c) = run_spec(&plain);
        assert_eq!((c.left, c.returned), (1, 0), "no services: the call ends the row, named: {t}");
        assert!(t.contains("KERNEL32.dll!EnterCriticalSection"), "{t}");
        let with = spec_at(CS_CALL, "imports: [EnterCriticalSection]\n", "", "eax", "[[]]");
        let (t, c) = run_spec(&with);
        assert_eq!((c.left, c.returned), (0, 1), "{t}");
        let v = Vectors::parse(&t).unwrap();
        assert_eq!(v.cases[0].output_u32(0), 0);
        assert_eq!(v.header("imports"), Some("EnterCriticalSection=model"));
        assert_eq!(v.via(0), vec!["EnterCriticalSectionx1"], "{t}");
    }

    #[test]
    fn an_import_without_a_model_still_ends_the_row_named_and_an_unknown_model_is_refused() {
        use crate::fn_emu::fixture::*;
        let (t, c) = run_spec(&spec_at(LEAVE, "imports: auto\n", "", "eax", "[[]]"));
        assert_eq!(c.left, 1, "{t}");
        assert!(t.contains("kernel32.dll!Sleep"), "{t}");
        let spec: Spec = serde_norway::from_str(&spec_at(CS_CALL, "imports: [Sleep]\n", "", "eax", "[[]]")).unwrap();
        let err = vectors_for(&spec, "x", &fixture::image(), "00", "raw", &Ctx { spec_dir: Path::new("."), dump: None }).expect_err("refused");
        assert!(err.contains("no model for \"Sleep\""), "{err}");
    }

    #[test]
    fn the_thread_block_serves_tls_slots_and_fs_and_the_row_records_the_read() {
        use crate::fn_emu::fixture::*;
        let t = spec_at(TLS_CALL, "imports: [TlsGetValue]\nthread: {tls_slots: {3: 0x1234}}\n", "", "eax", "[[]]");
        let (text, _) = run_spec(&t);
        let v = Vectors::parse(&text).unwrap();
        assert_eq!(v.cases[0].output_u32(0), 0x1234, "{text}");
        assert!(v.via(0).contains(&"TlsGetValue(3)"), "{text}");
        let fs = spec_at(FS_READ, "", "", "eax", "[[]]");
        let (text, c) = run_spec(&fs);
        assert_eq!(c.fault, 1, "without a thread block fs:[0x18] is a fault: {text}");
        let fs = spec_at(FS_READ, "thread: {}\n", "", "eax", "[[]]");
        let (text, c) = run_spec(&fs);
        assert_eq!(c.returned, 1, "{text}");
        let v = Vectors::parse(&text).unwrap();
        assert_eq!(v.cases[0].output_u32(0), crate::fn_services::TEB_BASE, "fs:[0x18] is the block's own address");
        assert!(v.via(0).contains(&"read teb+0x18 (4B)"), "{text}");
    }

    #[test]
    fn memset_is_a_model_that_writes_only_the_cases_buffers() {
        use crate::fn_emu::fixture::*;
        let spec = |size: usize| spec_at(MEMSET_CALL, "imports: [memset]\n", &format!("{{name: p, kind: out, size: {size}, fill: 0x11}}"), "\"out:p\"", "[[]]");
        let (text, c) = run_spec(&spec(8));
        assert_eq!(c.returned, 1, "{text}");
        assert_eq!(Vectors::parse(&text).unwrap().cases[0].outputs[0], [0xAB, 0xAB, 0xAB, 0xAB, 0x11, 0x11, 0x11, 0x11]);
        let (text, c) = run_spec(&spec(2));
        assert_eq!(c.fault, 1, "a write past the 2-byte buffer is a fault: {text}");
        assert!(text.contains("memset: write 4B outside the argument buffers"), "{text}");
    }

    #[test]
    fn an_import_without_a_model_on_a_stub_page_still_ends_the_row_named() {
        use crate::fn_emu::fixture::*;
        // GetCurrentProcess is at 0x77771040, on the page of the EnterCriticalSection / TlsGetValue / memset stubs
        let (t, c) = run_spec(&spec_at(UNMODELLED_CALL, "imports: auto\n", "", "eax", "[[]]"));
        assert_eq!((c.left, c.returned), (1, 0), "{t}");
        assert!(t.contains("0x77771040 KERNEL32.dll!GetCurrentProcess from 0x77771040"), "{t}");
    }

    #[test]
    fn no_address_of_a_stub_page_but_a_stubs_own_can_be_entered() {
        use crate::fn_emu::fixture::*;
        use crate::fn_emu::{Machine, Setup, Stop};
        let image = fixture::image();
        let mut machine = Machine::new(&image).unwrap();
        let keys: ServiceKeys = serde_norway::from_str("imports: auto\n").unwrap();
        let table = machine.import_table();
        let services = crate::fn_services::build(&keys, &ImageFacts { imports: &table, securom: None }, &Ctx { spec_dir: Path::new("."), dump: None }).unwrap();
        machine.configure(services).unwrap();
        let stubs = [0x7777_1000u32, 0x7777_1010, 0x7777_1020];
        let (mut entered, mut named) = (0, 0);
        for at in 0x7777_1000u32..0x7777_2000 {
            let run = machine.run(&Setup { entry: at, ..setup(at, &[]) }).unwrap();
            if stubs.contains(&at) {
                assert_eq!(run.stop, Stop::Returned, "a registered stub returns to its caller: 0x{at:08x}");
                continue;
            }
            match &run.stop {
                Stop::Left { import: Some(n), target, .. } => {
                    assert_eq!((*target, n.as_str()), (0x7777_1040, "KERNEL32.dll!GetCurrentProcess"));
                    named += 1;
                }
                Stop::Fault(t) => {
                    assert!(t.contains("a page of import stubs"), "0x{at:08x}: {t}");
                    entered += 1;
                }
                other => panic!("0x{at:08x} was entered and ran: {other:?}"),
            }
        }
        assert_eq!((named, entered), (1, 0x1000 - 4), "every other address of the page ends the case, named");
    }

    #[test]
    fn a_machine_that_had_a_thread_block_runs_as_a_fresh_one() {
        use crate::fn_emu::fixture::*;
        use crate::fn_emu::{Machine, Setup};
        let image = fixture::image();
        let mut reused = Machine::new(&image).unwrap();
        let keys: ServiceKeys = serde_norway::from_str("imports: auto\n").unwrap();
        let table = reused.import_table();
        let services = crate::fn_services::build(&keys, &ImageFacts { imports: &table, securom: None }, &Ctx { spec_dir: Path::new("."), dump: None }).unwrap();
        reused.configure(services).unwrap();
        reused.run(&setup(FS_READ, &[])).unwrap();
        reused.configure(None).unwrap();
        let mut fresh = Machine::new(&image).unwrap();
        for (entry, args) in [(ADD, vec![40, 2]), (CS_CALL, vec![]), (FS_READ, vec![]), (FAULT, vec![0x1234_5678]), (STDCALL, vec![50, 8]), (STALE, vec![])] {
            let (a, b) = (reused.run(&Setup { entry, ..setup(entry, &args) }).unwrap(), fresh.run(&Setup { entry, ..setup(entry, &args) }).unwrap());
            assert_eq!((a.stop, a.eax, a.esp, a.edx), (b.stop, b.eax, b.esp, b.edx), "entry 0x{entry:08x}");
        }
    }

    #[test]
    fn a_capture_of_the_x87_status_word_says_it_is_the_emulators() {
        use crate::fn_emu::fixture::*;
        let (t, _) = run_spec(&spec_at(FLD_LOAD, "", "{name: a, kind: f32}", "st0, fpsw", "[[1.5]]"));
        assert!(t.contains("# fpsw: emulator"), "{t}");
        let (t, _) = run_spec(&spec_at(FLD_LOAD, "", "{name: a, kind: f32}", "st0", "[[1.5]]"));
        assert!(!t.contains("# fpsw:"), "{t}");
    }

    #[test]
    fn the_bump_allocator_hands_out_blocks_and_the_row_lists_them() {
        use crate::fn_emu::fixture::*;
        let extra = format!("allocator: {{kind: bump, entries: [{{at: 0x{ALLOC_FN:08x}, op: alloc, size: \"stack:0\"}}]}}\n");
        let (text, c) = run_spec(&spec_at(ALLOC_CALL, &extra, "", "eax", "[[]]"));
        assert_eq!(c.returned, 1, "{text}");
        let v = Vectors::parse(&text).unwrap();
        assert_eq!(v.cases[0].output_u32(0), 0x1122_3344);
        assert!(v.via(0).iter().any(|s| s.starts_with("block 0x0C000000+16")), "{:?}", v.via(0));
        assert_eq!(v.header("imports"), Some(format!("0x{ALLOC_FN:08x}=bump-alloc").as_str()));
    }

    #[test]
    fn edges_can_stay_inside_bounds_or_be_left_out_and_a_pointer_can_point_into_a_buffer() {
        use crate::fn_emu::fixture::*;
        let ints = |edge: &str| {
            let text = format!("function: 0x{ADD:08x}\nconvention: cdecl\nfpu_cw: 0x027F\nargs: [{{name: a, kind: int, min: 0, max: 8{edge}}}, {{name: b, kind: int}}]\ncapture: [eax]\ngenerate: {{seed: 1, count: 0}}\n");
            let v = Vectors::parse(&run_spec(&text).0).unwrap();
            v.cases.iter().map(|c| c.input_u32(0) as i32).collect::<Vec<i32>>()
        };
        let all = ints("");
        assert!(all.contains(&i32::MIN) && all.contains(&-1), "today's behaviour is kept: {all:?}");
        let bounded = ints(", edges: bounded");
        assert!(bounded.iter().all(|a| (0..=8).contains(a)), "{bounded:?}");
        assert!(bounded.contains(&0) && bounded.contains(&1) && bounded.contains(&8), "{bounded:?}");
        let none = ints(", edges: false");
        assert_eq!(none.iter().filter(|a| **a != 4).count(), 0, "only the default (the middle of 0..8) is left: {none:?}");
        // a pointer 8 bytes into another buffer
        let ptr = "function: 0x00401060\nconvention: cdecl\nfpu_cw: 0x027F\nargs: [{name: obj, kind: in, size: 8, fields: [{name: p, offset: 0, kind: ptr, to: heap, at: 8}]}, {name: heap, kind: heap, size: 16, fill: 0x5A}]\ncapture: [eax]\ncases: [{}]\n";
        let (t, c) = run_spec(ptr);
        assert_eq!(c.returned, 1, "{t}");
        assert_eq!(Vectors::parse(&t).unwrap().cases[0].output_u32(0), 0x0E00_0210 + 8, "the dword read is the pointer, 8 bytes into the heap object: {t}");
    }

    #[test]
    fn the_three_places_the_emulator_is_not_the_processor_are_marked() {
        use crate::fn_emu::fixture::*;
        let (text, _) = run_spec(&spec_at(FLD_LOAD, "", "{name: a, kind: f32}", "st0", "[[\"0x7FA00000\"], [\"0x7FC00000\"]]"));
        let v = Vectors::parse(&text).unwrap();
        assert_eq!(v.marks(0), vec![Mark { kind: MarkKind::X87SignallingLoad, at: FLD_LOAD }], "{text}");
        assert!(v.is_evidence(1), "a quiet NaN is loaded as it is: {text}");
        let sse = spec_at(SSE_ADD, "", "{name: a, kind: f32}, {name: b, kind: f32}", "xmm0_lo32", "[[\"0x7FC00001\", \"0x7FC00002\"], [\"0x7FC00001\", \"0x7FC00001\"], [1.0, 2.0]]");
        let v = Vectors::parse(&run_spec(&sse).0).unwrap();
        assert_eq!(v.marks(0), vec![Mark { kind: MarkKind::SseTwoNans, at: SSE_ADD + 6 }]);
        assert!(v.is_evidence(1) && v.is_evidence(2));
        let tie = spec_at(X87_ADD, "", "{name: a, kind: f32}, {name: b, kind: f32}", "st0", "[[\"0x7FC00001\", \"0xFFC00001\"], [\"0x7FC00001\", \"0x7FC00002\"]]");
        let v = Vectors::parse(&run_spec(&tie).0).unwrap();
        assert_eq!(v.marks(0), vec![Mark { kind: MarkKind::X87NanTie, at: X87_ADD + 4 }]);
        assert!(v.is_evidence(1));
    }

    const STUB_SPEC: &str = r#"
function: STUB_FN
convention: cdecl
fpu_cw: 0x027F
stubs:
  - {name: m, convention: thiscall, args: [{name: this}, {name: p, bytes: PBYTES}, {name: n}], returns: RETURNS}
args:
  - {name: obj, kind: in, size: 8, fields: [{name: vt, offset: 0, kind: ptr, to: vt}]}
  - {name: vt, kind: heap, size: 0x20, fields: [{name: m, offset: 0x10, kind: stub, to: m}]}
capture: [eax, calls]
cases: [{}]
"#;

    fn stub_spec(pbytes: &str, returns: &str) -> String {
        use crate::fn_emu::fixture::STUB_CALL;
        STUB_SPEC.replace("STUB_FN", &format!("0x{STUB_CALL:08x}")).replace("PBYTES", pbytes).replace("RETURNS", returns)
    }

    #[test]
    fn a_recording_stub_in_a_vtable_slot_records_the_call_and_answers_with_the_specs_value() {
        let (text, c) = run_spec(&stub_spec("4", "[0x55, 0x66]"));
        assert_eq!((c.returned, c.fault), (1, 0), "{text}");
        let v = Vectors::parse(&text).unwrap();
        assert_eq!(v.cases[0].output_u32(0), 0x55, "the first call answers the first value");
        let stubs = v.stubs().unwrap();
        assert_eq!((stubs.len(), stubs[0].name.as_str(), stubs[0].at), (1, "m", 0x0D20_0000));
        let calls = v.calls(0, 1).unwrap();
        assert_eq!(calls.len(), 1, "{text}");
        let call = &calls[0];
        assert_eq!(call.stub, "m");
        assert_eq!(call.args.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["this", "p", "n"]);
        // obj is the first pool buffer (0x0E000100), vt the second (0x0E000210)
        assert_eq!(call.args[0].word, 0x0E00_0100, "this arrives in ecx");
        assert_eq!(call.args[1].word, 0x0E00_0100, "p is the pointer pushed");
        assert_eq!(call.args[1].bytes, 0x0E00_0210u32.to_le_bytes(), "the 4 bytes behind p are obj's first word, the vtable pointer");
        assert_eq!(call.args[2].word, 0x22);
        assert!(v.via(0).contains(&"stub mx1"), "{:?}", v.via(0));
    }

    #[test]
    fn a_recording_stub_that_cannot_answer_or_read_its_pointer_ends_the_row_named() {
        let (text, c) = run_spec(&stub_spec("4", "[]"));
        assert_eq!((c.fault, c.returned), (1, 0), "{text}");
        assert!(text.contains("stub m: call 1 but `returns` lists 0 values"), "{text}");
        let (text, c) = run_spec(&stub_spec("0x400", "0"));
        assert_eq!((c.fault, c.returned), (1, 0), "{text}");
        assert!(text.contains("stub m argument p: read 1024B outside the argument buffers"), "{text}");
    }

    #[test]
    fn a_recording_stub_is_entered_only_at_its_own_address() {
        use crate::fn_emu::fixture::*;
        let auto = format!("function: 0x{CALL_AUTO_STUB_INNER:08x}\nconvention: cdecl\nfpu_cw: 0x027F\nstubs: [{{name: m, convention: stdcall, args: [{{name: a}}], returns: 1}}]\nargs: []\ncapture: [eax]\ncases: [[]]\n");
        // STDCALL4 is `ret 4`: a stub standing there declares one stack argument, or the spec is refused (see `a_stub_at_a_function_of_the_image_is_checked_against_its_ret`)
        let (text, c) = run_spec(&auto);
        assert_eq!((c.fault, c.returned), (1, 0), "{text}");
        assert!(text.contains("0x0D200001, inside a recording stub, at an address that is not the stub's own"), "{text}");
        let image = format!("function: 0x{CALL_IMAGE_STUB_INNER:08x}\nconvention: cdecl\nfpu_cw: 0x027F\nstubs: [{{name: m, at: 0x{STDCALL4:08x}, convention: stdcall, args: [{{name: a}}], returns: 1}}]\nargs: []\ncapture: [eax]\ncases: [[]]\n");
        let (text, c) = run_spec(&image);
        assert_eq!((c.fault, c.returned), (1, 0), "{text}");
        assert!(text.contains("inside a recording stub"), "{text}");
        let refused = |text: &str| {
            let spec: Spec = serde_norway::from_str(text).unwrap();
            vectors_for(&spec, text, &fixture::image(), "00", "raw", &Ctx { spec_dir: Path::new("."), dump: None }).expect_err("refused")
        };
        let same_at = auto.replace("returns: 1}]", "returns: 1}, {name: m2, at: 0x0D200000, convention: cdecl, returns: 2}]");
        assert!(refused(&same_at).contains("is already another stub's"), "{}", refused(&same_at));
        let same_name = auto.replace("returns: 1}]", "returns: 1}, {name: m, convention: cdecl, returns: 2}]");
        assert!(refused(&same_name).contains("two stubs are named \"m\""), "{}", refused(&same_name));
    }

    fn stub_at(function: u32, at: Option<u32>, convention: &str, args: usize) -> String {
        let at = at.map(|a| format!("at: 0x{a:08x}, ")).unwrap_or_default();
        let args = (0..args).map(|i| format!("{{name: a{i}}}")).collect::<Vec<_>>().join(", ");
        format!("function: 0x{function:08x}\nconvention: cdecl\nfpu_cw: 0x027F\nstubs: [{{name: m, {at}convention: {convention}, args: [{args}], returns: 7}}]\nargs: []\ncapture: [eax, calls]\ncases: [[]]\n")
    }

    fn refusal(text: &str) -> String {
        let spec: Spec = serde_norway::from_str(text).unwrap();
        match vectors_for(&spec, text, &fixture::image(), "00", "raw", &Ctx { spec_dir: Path::new("."), dump: None }) {
            Ok(_) => String::new(),
            Err(e) => e,
        }
    }

    #[test]
    fn a_stub_at_a_function_of_the_image_is_checked_against_its_ret() {
        use crate::fn_emu::fixture::*;
        // STDCALL is `ret 8`, ALLOC_FN a plain `ret`
        let (text, _) = run_spec(&stub_at(ADD, Some(STDCALL), "stdcall", 2));
        assert!(text.contains("# stub_args: 0 m checked ret=8 at=0x004010a0"), "{text}");
        for args in [1, 3] {
            let e = refusal(&stub_at(ADD, Some(STDCALL), "stdcall", args));
            assert!(e.contains("stub m") && e.contains("0x004010a0") && e.contains("ret 8"), "{args} arguments: {e:?}");
        }
        let e = refusal(&stub_at(ADD, Some(STDCALL), "cdecl", 2));
        assert!(e.contains("ret 8"), "a cdecl stub where the function pops 8: {e:?}");
        let e = refusal(&stub_at(ADD, Some(ALLOC_FN), "stdcall", 1));
        assert!(e.contains("ret 4") || e.contains("plain `ret`"), "a stub that pops 4 where the function is a plain ret: {e:?}");
        // a plain ret and no arguments agree, but a caller-cleans function does not say how many arguments it takes
        let (text, _) = run_spec(&stub_at(ADD, Some(ALLOC_FN), "cdecl", 2));
        assert!(text.contains("# stub_args: 0 m unchecked"), "{text}");
        assert!(text.contains("caller cleans"), "the reason names the caller-cleans convention: {text}");
    }

    #[test]
    fn a_stub_with_no_function_behind_it_is_listed_as_unchecked_and_a_frame_pointer_does_not_change_that() {
        use crate::fn_emu::fixture::*;
        // the audit's case: the stub is declared with 3 stdcall arguments, the caller pushed 2 and keeps a frame pointer
        let (text, c) = run_spec(&stub_at(FRAME_STUB_CALL, None, "stdcall", 3));
        assert_eq!(c.returned, 1, "the frame pointer hides the mismatch from inside the stub: {text}");
        let v = Vectors::parse(&text).unwrap();
        let checks = v.stub_arg_checks().unwrap();
        assert_eq!(checks.len(), 1, "{text}");
        assert_eq!((checks[0].name.as_str(), checks[0].checked_ret), ("m", None), "{text}");
        assert!(checks[0].reason.contains("no function of the image"), "{}", checks[0].reason);
    }

    #[test]
    fn a_data_read_of_a_stub_page_ends_the_row() {
        use crate::fn_emu::fixture::*;
        let (text, c) = run_spec(&stub_at(READ_STUB_PAGE, None, "cdecl", 0));
        assert_eq!((c.fault, c.returned), (1, 0), "{text}");
        assert!(text.contains("data read") && text.contains("0x0D200804") && text.contains("stub page"), "{text}");
    }

    #[test]
    fn the_array_grow_entry_doubles_the_record_copies_the_elements_and_refuses_what_it_cannot_free() {
        use crate::fn_emu::fixture::*;
        let spec = |flags: &str, cases: &str| {
            format!(
                "function: 0x{GROW_CALL:08x}\nconvention: cdecl\nfpu_cw: 0x027F\nallocator: {{kind: bump, entries: [{{at: 0x{ALLOC_FN:08x}, op: grow, ptr: \"stack:0\", size: \"stack:1\"}}]}}\nargs:\n  - {{name: rec, kind: inout, size: 12, fields: [{{name: data, offset: 0, kind: ptr, to: arr}}, {{name: count, offset: 4, kind: int, min: 0, max: 8, default: 2}}, {{name: flags, offset: 8, kind: int, default: \"{flags}\"}}]}}\n  - {{name: arr, kind: heap, size: 16, fill: 0x5A}}\ncapture: [\"out:rec\", \"mem:0x0C000000:12\"]\ncases: {cases}\n"
            )
        };
        let (text, c) = run_spec(&spec("0x80000000", "[{}, {rec: {count: 0}}]"));
        assert_eq!((c.returned, c.fault), (2, 0), "{text}");
        let v = Vectors::parse(&text).unwrap();
        let rec = |i: usize| -> Vec<u32> { v.cases[i].outputs[0].chunks(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect() };
        assert_eq!(rec(0), [0x0C00_0000, 2, 4], "a record of 2 elements grows to 4; the new data is the first bump block; bit 31 (static) is gone");
        assert_eq!(&v.cases[0].outputs[1][..8], &[0x5A; 8], "the 2 elements of 4 bytes were copied");
        assert_eq!(&v.cases[0].outputs[1][8..], &[0; 4], "the rest of the new block is zero (the exe's pool leaves it unspecified)");
        assert_eq!(rec(1), [0x0C00_0000, 0, 1], "an empty record grows to 1 element");
        assert!(v.via(0).iter().any(|s| s.starts_with("grow 0x") && s.ends_with("2 -> 4 elements of 4")), "{:?}", v.via(0));
        let (text, c) = run_spec(&spec("0", "[{}]"));
        assert_eq!((c.fault, c.returned), (1, 0), "a record that owns its data frees it to the pool: {text}");
        assert!(text.contains("owns its data (bit 31 clear)"), "{text}");
    }

    #[test]
    fn a_thread_word_names_a_buffer_and_gets_its_address_in_every_case() {
        use crate::fn_emu::fixture::*;
        let spec = |tls: &str, cases: &str| {
            format!("function: 0x{TLS_CALL:08x}\nconvention: cdecl\nfpu_cw: 0x027F\nimports: [TlsGetValue]\nthread: {{tls_slots: {{3: {tls}}}}}\nargs: [{{name: first, kind: heap, size: 16}}, {{name: buf, kind: heap, size: 16}}]\ncapture: [eax]\ncases: {cases}\n")
        };
        let eax = |tls: &str, cases: &str| {
            let (text, c) = run_spec(&spec(tls, cases));
            assert_eq!(c.fault, 0, "{text}");
            Vectors::parse(&text).unwrap().cases.iter().map(|c| c.output_u32(0)).collect::<Vec<u32>>()
        };
        // first sits at 0x0E000100 and buf after it: (0x0E000100 + 16 + 0x100 + 0xF) & !0xF
        assert_eq!(eax("buf", "[{}]"), [0x0E00_0210], "the slot holds buf's address, not the first buffer's");
        assert_eq!(eax("\"buf+0x8\"", "[{}]"), [0x0E00_0218]);
        assert_eq!(eax("buf", "[{buf: null}]"), [0], "a NULL buffer is a NULL word");
        let bad = spec("nope", "[{}]");
        let parsed: Spec = serde_norway::from_str(&bad).unwrap();
        let err = vectors_for(&parsed, &bad, &fixture::image(), "00", "raw", &Ctx { spec_dir: Path::new("."), dump: None }).expect_err("refused");
        assert!(err.contains("no argument named \"nope\""), "{err}");
    }

    #[test]
    fn a_dump_range_without_a_dump_is_refused_by_name() {
        use crate::fn_emu::fixture::*;
        let text = format!("function: 0x{ADD:08x}\nconvention: cdecl\nfpu_cw: 0x027F\nargs: [{{name: w, kind: dump, address: 0x1C9D2000, size: 0x1000}}]\ncapture: [eax]\ncases: [{{}}]\n");
        let spec: Spec = serde_norway::from_str(&text).unwrap();
        let err = vectors_for(&spec, &text, &fixture::image(), "00", "raw", &Ctx { spec_dir: Path::new("."), dump: None }).expect_err("refused");
        assert!(err.contains("needs a dump"), "{err}");
    }

    /// Tests on the retail exe and a memory dump: run with `--features retail`; a missing file fails the test.
    #[cfg(feature = "retail")]
    mod retail {
        use super::*;

        fn root() -> PathBuf {
            let mut d = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            loop {
                if d.join("game-files/canonical/dumps/mercs2_unpacked.exe").is_file() {
                    return d;
                }
                assert!(d.pop(), "no game-files/canonical/dumps/mercs2_unpacked.exe above the crate");
            }
        }

        fn run_real(spec: &str) -> (String, Counts) {
            let root = root();
            let dump = root.join("game-files/memory-dumps/updated-chris-exports/20261021_chris-jacobs-mid-mission.dmp");
            assert!(dump.is_file(), "{} is missing", dump.display());
            std::env::set_current_dir(&root).unwrap();
            vectors_text(spec, &root, Some(&root.join("game-files/canonical/dumps/mercs2_unpacked.exe")), Some(&dump)).expect("vectors")
        }

        #[test]
        fn a_securom_slot_is_resolved_from_the_dump_and_the_row_names_it() {
            let spec = "function: 0x00401000\nconvention: cdecl\nfpu_cw: 0x027F\nslots: auto\nargs: [{name: a, kind: int}]\ncapture: [eax]\ncases: [[1]]\n";
            let (t, _) = run_real(spec);
            let v = Vectors::parse(&t).unwrap();
            assert!(v.via(0).iter().any(|s| s.starts_with("slot 0x0245E52C -> 0x004FBA90")), "{t}");
        }

        #[test]
        fn sqrt_of_a_negative_a_nan_and_minus_infinity_runs_the_errno_path_and_gives_the_x87_answers() {
            // __getvalueindex 15 and __flsindex 6 are the runtime's own words in the dump (TlsGetValue(15), the dword at 0x6CD8F1F0)
            let spec = "function: 0x009EE730\nconvention: cdecl\nfpu_cw: 0x027F\nlibraries: [msvcr80.dll]\nimports: auto\nthread: {tls_slots: {15: fls_get_value}, fls: {6: block}}\nargs: [{name: x, kind: f64, reg: st0}]\ncapture: [st0]\ncases: [[-1.0], [\"nan\"], [\"-inf\"], [\"inf\"], [0.0], [\"-0\"], [2.0]]\n";
            let (t, c) = run_real(spec);
            assert_eq!((c.returned, c.left, c.fault), (7, 0, 0), "{t}");
            let v = Vectors::parse(&t).unwrap();
            let st0 = |i: usize| encode_hex(&v.cases[i].outputs[0]);
            // x87 fsqrt: a negative or -inf is invalid and gives the default NaN; a quiet NaN stays; +inf stays; -0 stays
            assert_eq!(st0(0), "00000000000000c0ffff", "sqrt(-1)");
            assert_eq!(st0(1), "00000000000000c0ff7f", "sqrt(qNaN)");
            assert_eq!(st0(2), "00000000000000c0ffff", "sqrt(-inf)");
            assert_eq!(st0(3), "0000000000000080ff7f", "sqrt(+inf)");
            assert_eq!(st0(5), "00000000000000000080", "sqrt(-0)");
            assert!(v.via(0).contains(&"FlsGetValue(6)") && v.via(0).contains(&"GetLastError"), "the errno path ran: {:?}", v.via(0));
        }

        #[test]
        fn a_live_object_from_the_dump_runs_and_a_pointer_that_leaves_the_mapped_pages_ends_the_row_named() {
            // 0xA12640 on the live object at 0x1C9D2020 (vtable 0xB6C588): its words, its MOPP code and its code info are on the mapped page
            let spec = |code_info: &str| {
                format!("function: 0x00A12640\nconvention: thiscall\npops: 12\nfpu_cw: 0x027F\nimports: auto\npoke: [{{address: 0x00DFE754, bytes: \"16000000\"}}, {{address: 0x00E78B7D, bytes: \"01\"}}]\nthread: {{tls_slots: {{22: tls}}}}\nargs:\n  - {{name: world, kind: dump, address: 0x1C9D2000, size: 0x1000, fields: [{{name: code_info, offset: 0x54, kind: int, default: {code_info}}}]}}\n  - {{name: obj, kind: ptr, to: world, at: 0x20}}\n  - {{name: ctx, kind: out, size: 0x80, fill: 0}}\n  - {{name: ray, kind: in, size: 0x28, fields: [{{name: f1, offset: 4, kind: f32, default: 0.2}}]}}\n  - {{name: hits, kind: inout, size: 0x80}}\n  - {{name: tls, kind: heap, size: 0x20, fields: [{{name: cursor, offset: 4, kind: ptr, to: tlsrec}}, {{name: end, offset: 0xC, kind: ptr, to: tlsrec, at: 0x30}}]}}\n  - {{name: tlsrec, kind: heap, size: 0x40}}\ncapture: [eax]\ncases: [{{}}]\n")
            };
            let (t, c) = run_real(&spec("0x1C9D20D0"));
            assert_eq!((c.returned, c.fault), (1, 0), "{t}");
            let v = Vectors::parse(&t).unwrap();
            assert!(v.header.iter().any(|(k, val)| k == "dump_map" && val.starts_with("world address=0x1c9d2000 size=0x1000 sha256=") && val.contains("pages_not_captured=0")), "{t}");
            assert!(v.via(0).contains(&"TlsGetValue(22)"), "the TLS slot named a buffer: {:?}", v.via(0));
            let (t, c) = run_real(&spec("0x2A000000"));
            assert_eq!((c.returned, c.fault), (0, 1), "{t}");
            assert!(t.contains("unmapped 0x2A0000"), "an address outside the mapped pages is a fault with the address, not a zero page: {t}");
        }

        #[test]
        fn the_loader_models_answer_from_the_dump_and_strtod_runs_through_the_real_decode_pointer() {
            let spec = "function: 0x00869B40\nconvention: cdecl\nfpu_cw: 0x027F\nimports: [auto, GetModuleHandleA, GetProcAddress, InterlockedIncrement, InterlockedDecrement, InterlockedExchange, InterlockedExchangeAdd, InterlockedCompareExchange]\nlibraries: [msvcr80.dll, ntdll.dll]\nthread: {fls: {6: block}}\nargs:\n  - {name: s, kind: in, size: 32, reg: esi}\n  - {name: f, kind: out, size: 4, reg: edi}\n  - {name: locale, kind: dump, address: 0x05890000, size: 0x4000}\ncapture: [eax, \"out:f\"]\ncases:\n  - {s: \"31322e3500000000000000000000000000000000000000000000000000000000\"}\n  - {s: \"6162630000000000000000000000000000000000000000000000000000000000\"}\n";
            let (t, c) = run_real(spec);
            assert_eq!((c.returned, c.fault, c.left), (2, 0, 0), "{t}");
            let v = Vectors::parse(&t).unwrap();
            assert_eq!((v.cases[0].output_u32(0) & 0xFF, v.cases[0].outputs[1].clone()), (1, 12.5f32.to_le_bytes().to_vec()), "strtod(\"12.5\")");
            assert_eq!(v.cases[1].output_u32(0) & 0xFF, 0, "\"abc\" is not a number");
            let via = v.via(0);
            assert!(via.contains(&"GetModuleHandleA(\"KERNEL32.DLL\")=0x76800000"), "{via:?}");
            assert!(via.contains(&"GetProcAddress(0x76800000,\"DecodePointer\")=0x77c6aef0"), "kernel32 forwards DecodePointer to ntdll's RtlDecodePointer: {via:?}");
            assert!(via.contains(&"ntdll.dll!RtlDecodePointerx1"), "the pointer was decoded by ntdll's own code with the dump's cookie: {via:?}");
        }

        /// The `eax` of every row of a vectors text (the first capture), as a word.
        fn eax_rows(t: &str) -> Vec<u32> {
            Vectors::parse(t).unwrap().cases.iter().map(|c| if c.outputs.is_empty() { 0xDEAD_0000 } else { c.output_u32(0) }).collect()
        }

        // The same case twice (the `dummy` argument keeps the spec from dropping the second as a duplicate) must give the same row.

        #[test]
        fn a_write_to_a_dump_page_outside_the_declared_range_does_not_reach_the_next_case() {
            // mov ecx,[esp+4]; mov edx,[esp+8]; mov eax,[edx]; mov dword [ecx],0x11223344; ret
            let spec = "function: 0x00403ff6\nconvention: cdecl\nfpu_cw: 0x027F\npoke: [{address: 0x00403ff6, bytes: \"8B4C24048B5424088B02C70144332211C3\"}]\nargs: [{name: world, kind: dump, address: 0x1C9D2020, size: 0x40}, {name: p, kind: int}, {name: q, kind: int}, {name: dummy, kind: int}]\ncapture: [eax]\ncases:\n  - [\"0x1C9D2040\", \"0x1C9D2040\", 0]\n  - [\"0x1C9D2040\", \"0x1C9D2040\", 1]\n  - [\"0x1C9D2800\", \"0x1C9D2800\", 0]\n  - [\"0x1C9D2800\", \"0x1C9D2800\", 1]\n  - [\"0x1C9D2010\", \"0x1C9D2010\", 0]\n  - [\"0x1C9D2010\", \"0x1C9D2010\", 1]\n";
            let (t, c) = run_real(spec);
            assert_eq!(c.returned, 6, "{t}");
            let e = eax_rows(&t);
            assert_eq!((e[0], e[2], e[4]), (e[1], e[3], e[5]), "each pair is one case twice: {e:x?}");
        }

        #[test]
        fn a_model_write_to_dump_data_does_not_reach_the_next_case() {
            // push [esp+4]; call [InterlockedIncrement]; ret  (the new value comes back)
            let spec = "function: 0x00403ff6\nconvention: cdecl\nfpu_cw: 0x027F\npoke: [{address: 0x00403ff6, bytes: \"FF742404FF153451B000C3\"}]\nimports: [auto, InterlockedIncrement]\nargs: [{name: world, kind: dump, address: 0x1C9D2000, size: 0x1000}, {name: p, kind: int}, {name: dummy, kind: int}]\ncapture: [eax, \"out:world\"]\ncases:\n  - {p: \"0x1C9D2040\", dummy: 0}\n  - {p: \"0x1C9D2040\", dummy: 1}\n  - {p: \"0x1C9D2040\", dummy: 2}\n  - {p: \"0x1C9D2800\", dummy: 0}\n  - {p: \"0x1C9D2800\", dummy: 1}\n";
            let (t, c) = run_real(spec);
            assert_eq!(c.returned, 5, "{t}");
            let v = Vectors::parse(&t).unwrap();
            let rows: Vec<(&[u8], &[u8])> = v.cases.iter().map(|c| (&c.outputs[0][..], &c.outputs[1][..])).collect();
            assert!(rows[0] == rows[1] && rows[1] == rows[2], "the same case three times: {rows:x?}");
            assert!(rows[3] == rows[4], "the same case twice, on a page outside the declared range: {rows:x?}");
        }

        #[test]
        fn a_model_write_to_a_library_page_does_not_reach_the_next_case() {
            // the dword at 0x6CD8F1F0 is the C runtime's `__flsindex`, in the dump's msvcr80 pages
            let spec = "function: 0x00403ff6\nconvention: cdecl\nfpu_cw: 0x027F\npoke: [{address: 0x00403ff6, bytes: \"FF742404FF153451B000C3\"}]\nlibraries: [msvcr80.dll]\nimports: [auto, InterlockedIncrement]\nargs: [{name: p, kind: int}, {name: dummy, kind: int}]\ncapture: [eax]\ncases:\n  - {p: \"0x6CD8F1F0\", dummy: 0}\n  - {p: \"0x6CD8F1F0\", dummy: 1}\n  - {p: \"0x6CD8F1F0\", dummy: 2}\n";
            let (t, c) = run_real(spec);
            assert_eq!(c.returned, 3, "{t}");
            let e = eax_rows(&t);
            assert!(e[0] == e[1] && e[1] == e[2], "{e:x?}");
        }

        #[test]
        fn the_locale_reference_count_the_c_runtime_takes_is_the_same_in_every_case() {
            let strings = ["31322e35", "30783146", "20372020", "61626300", "31653430", "00000000", "312e3578", "696e6600", "2d312e32"];
            let cases: String = strings.iter().map(|s| format!("  - {{s: \"{s}{}\"}}\n", "00".repeat(32 - 4))).collect();
            let spec = format!("function: 0x00869b40\nconvention: cdecl\nfpu_cw: 0x027F\nimports: [auto, GetModuleHandleA, GetProcAddress, InterlockedIncrement, InterlockedDecrement, InterlockedExchange, InterlockedExchangeAdd, InterlockedCompareExchange]\nlibraries: [msvcr80.dll, ntdll.dll]\nthread: {{fls: {{6: block}}}}\nargs:\n  - {{name: s, kind: in, size: 32, reg: esi}}\n  - {{name: f, kind: out, size: 4, reg: edi}}\n  - {{name: locale, kind: dump, address: 0x05890000, size: 0x4000}}\ncapture: [eax, \"out:locale\"]\ncases:\n{cases}");
            let (t, c) = run_real(&spec);
            assert_eq!((c.returned, c.fault), (9, 0), "{t}");
            let v = Vectors::parse(&t).unwrap();
            let count: Vec<&[u8]> = v.cases.iter().map(|c| &c.outputs[1][0x1778..0x177C]).collect();
            assert!(count.windows(2).all(|w| w[0] == w[1]), "the count the first case saw is the count every case sees: {count:x?}");
        }

        fn name_hex(s: &str) -> String {
            let mut b = s.as_bytes().to_vec();
            b.resize(96, 0);
            encode_hex(&b)
        }

        fn module_handle_rows(names: &[&str]) -> (String, Counts) {
            let cases: String = names.iter().map(|n| format!("  - {{s: \"{}\"}}\n", name_hex(n))).collect();
            // push [esp+4]; call [GetModuleHandleA]; mov esi,eax; call [GetLastError]; mov edx,eax; mov eax,esi; ret
            let spec = format!("function: 0x00403ff6\nconvention: cdecl\nfpu_cw: 0x027F\npoke: [{{address: 0x00403ff6, bytes: \"FF742404FF156C51B00089C6FF156051B00089C289F0C3\"}}]\nimports: [auto, GetModuleHandleA]\nargs: [{{name: s, kind: in, size: 96}}]\ncapture: [\"edx:eax\"]\ncases:\n{cases}");
            run_real(&spec)
        }

        #[test]
        fn get_module_handle_matches_a_name_as_windows_does_and_ends_the_row_for_a_form_it_cannot_cite() {
            let names = [
                "kernel32.dll",                       // 0 the file name
                "KERNEL32",                           // 1 no extension: `.dll` appended
                "C:\\Windows\\System32\\kernel32.dll", // 2 the dump's own path
                "c:\\windows\\system32\\KERNEL32.DLL", // 3 case independent
                "C:\\Windows\\System32\\kernel32",    // 4 a path without the extension
                "C:\\Windows\\System32\\ntdll.dll",    // 5 another module, by its path
                "kernel32.",                          // 6 a trailing point: the name has no extension, no such module
                "C:\\Other\\kernel32.dll",             // 7 the file name of a loaded module in another directory
                "C:/Windows/System32/kernel32.dll",   // 8 forward slashes
                "..\\System32\\kernel32.dll",          // 9 a relative path
                "",                                   // 10 empty
                "nonexistent.dll",                    // 11 not loaded
            ];
            let (t, _) = module_handle_rows(&names);
            let v = Vectors::parse(&t).unwrap();
            let got = |i: usize| -> Option<(u32, u32)> { v.cases[i].outputs.first().map(|o| (u32::from_le_bytes(o[..4].try_into().unwrap()), u32::from_le_bytes(o[4..8].try_into().unwrap()))) };
            for i in [0, 1, 2, 3, 4] {
                assert_eq!(got(i), Some((0x7680_0000, 0)), "name {:?}: {t}", names[i]);
            }
            let ntdll = got(5).expect("ntdll by its path").0;
            assert!(ntdll != 0 && ntdll != 0x7680_0000, "{t}");
            for i in [6, 11] {
                assert_eq!(got(i), Some((0, 126)), "name {:?} is not a loaded module: {t}", names[i]);
            }
            for i in [7, 8, 9, 10] {
                assert_eq!(v.cases[i].end, mercs2_formats::fn_vectors::End::Fault, "name {:?} has no rule Microsoft documents, so the row ends: {t}", names[i]);
                assert!(v.cases[i].detail.contains("GetModuleHandleA"), "{}", v.cases[i].detail);
            }
        }

        #[test]
        fn the_c_runtime_sqrt_and_d3dx_run_as_the_dumps_own_code() {
            let sqrt = "function: 0x0087C1C0\nconvention: thiscall\npops: 8\nfpu_cw: 0x027F\nlibraries: [msvcr80.dll]\nimports: auto\nargs: [{name: from, kind: in, size: 12}, {name: to, kind: in, size: 12}, {name: out, kind: out, reg: ecx, size: 16}]\ncapture: [\"out:out\"]\ncases:\n  - {from: \"0000803f0000000000000000\", to: \"000000000000803f00000000\"}\n";
            let (t, c) = run_real(&sqrt);
            assert_eq!(c.returned, 1, "{t}");
            assert!(Vectors::parse(&t).unwrap().via(0).iter().any(|s| s.starts_with("msvcr80.dll!_CIsqrt")), "{t}");
            let q = "function: 0x0096BC7C\nconvention: stdcall\nfpu_cw: 0x027F\nlibraries: [d3dx9_36.dll]\nargs: [{name: out, kind: out, size: 16}, {name: q, kind: in, size: 16}]\ncapture: [\"out:out\"]\ncases:\n  - {q: \"00000000000000000000000000000040\"}\n";
            let (t, c) = run_real(q);
            assert_eq!(c.returned, 1, "{t}");
            assert_eq!(Vectors::parse(&t).unwrap().cases[0].outputs[0], [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x80, 0x3F], "the quaternion (0,0,0,2) normalised is (0,0,0,1)");
        }
    }

    #[test]
    fn a_spec_with_a_misspelled_key_is_refused() {
        let text = "function: 0x00401000\nconvention: cdecl\nfpu_cw: 0x027F\nargz: []\ncapture: []\n";
        let err = serde_norway::from_str::<Spec>(text).err().expect("refused");
        assert!(err.to_string().contains("argz") || err.to_string().contains("unknown"), "{err}");
    }

    /// `*arg`: the fixture's `mov eax,[esp+4]; mov eax,[eax]; ret`, so a case's row shows what the pointed field held.
    fn deref(args: &str, cases: &str) -> String {
        spec_at(fixture::FAULT, "", args, "eax", cases)
    }

    #[test]
    fn a_number_or_null_given_for_a_ptr_field_is_what_the_field_holds() {
        let args = "{name: obj, kind: in, size: 4, fields: [{name: p, offset: 0, kind: ptr, to: item}]}, {name: item, kind: heap, size: 4}";
        let text = deref(args, "[{}, {obj: {p: 0}}, {obj: {p: \"0x1234\"}}, {obj: {p: -1}}, {obj: {p: null}}]");
        let (t, c) = run_spec(&text);
        let v = Vectors::parse(&t).unwrap();
        let held: Vec<u32> = v.cases.iter().map(|c| c.output_u32(0)).collect();
        // `null` is the same case as 0, so it is not listed twice
        assert_eq!((c.returned, held), (4, vec![0x0E00_0210, 0, 0x1234, 0xFFFF_FFFF]), "{t}");
        assert_eq!(v.cases[1].inputs[0], [0, 0, 0, 0], "the row's input is the word the field held: {t}");
    }

    #[test]
    fn a_number_or_null_given_for_a_stub_field_replaces_the_stubs_address() {
        let text = "function: 0x00401060\nconvention: cdecl\nfpu_cw: 0x027F\nstubs: [{name: m, convention: cdecl, returns: 0}]\n\
                    args: [{name: vt, kind: in, size: 4, fields: [{name: m, offset: 0, kind: stub, to: m}]}]\ncapture: [eax]\ncases: [{}, {vt: {m: null}}, {vt: {m: 7}}]\n";
        let (t, _) = run_spec(text);
        let v = Vectors::parse(&t).unwrap();
        assert_eq!(v.cases.iter().map(|c| c.output_u32(0)).collect::<Vec<_>>(), [0x0D20_0000, 0, 7], "{t}");
    }

    #[test]
    fn edges_none_where_no_edge_is_ever_taken_is_accepted() {
        let args = "{name: obj, kind: in, size: 4, fields: [{name: p, offset: 0, kind: ptr, to: item, edges: none}]}, {name: item, kind: heap, size: 4}, {name: o, kind: out, size: 4, edges: false}";
        assert_eq!(run_spec(&deref(args, "[{}]")).1.returned, 1);
    }

    fn refused(text: &str) -> String {
        let spec: Spec = serde_norway::from_str(text).expect("spec");
        match vectors_for(&spec, text, &fixture::image(), "00", "raw", &Ctx { spec_dir: Path::new("."), dump: None }) {
            Ok((t, _)) => panic!("accepted:\n{text}\n{t}"),
            Err(e) => e,
        }
    }

    #[test]
    fn a_key_that_does_nothing_for_its_argument_or_field_is_refused_naming_its_line() {
        // one argument or field per line: line 5 is the one under test
        let head = "function: 0x00401060\nconvention: cdecl\nfpu_cw: 0x027F\nargs:\n";
        let tail = "  - {name: item, kind: heap, size: 8}\ncapture: [eax]\ncases: [{}]\n";
        let buffer = |extra: &str| format!("  - {{name: a, kind: in, size: 8, {extra}}}\n");
        let field = |f: &str| buffer(&format!("fields: [{f}]"));
        let bad: Vec<(String, &str)> = vec![
            (buffer("min: 0"), "min does nothing"),
            (buffer("max: 1"), "max does nothing"),
            (buffer("default: 1"), "default does nothing"),
            (buffer("edges: bounded"), "edges: bounded"),
            (buffer("edges: none, fields: [{name: x, offset: 0, kind: int}]"), "edges on a buffer with fields"),
            (buffer("address: 0x00402000"), "address belongs"),
            (buffer("to: item"), "to and at belong"),
            (field("{name: p, offset: 0, kind: ptr, to: item, default: 0}"), "default does nothing on a ptr field"),
            (field("{name: p, offset: 0, kind: ptr, to: item, min: 0}"), "min does nothing on a ptr field"),
            (field("{name: p, offset: 0, kind: ptr, to: item, edges: bounded}"), "edges does nothing on a ptr field"),
            (field("{name: x, offset: 0, kind: int, to: item}"), "`to` belongs"),
            (field("{name: x, offset: 0, kind: int, at: 4}"), "`at` belongs"),
            (field("{name: x, offset: 0, kind: int}, {name: x, offset: 4, kind: int}"), "two fields have this name"),
            (field("{name: x, offset: 0, kind: int}, {name: y, offset: 2, kind: u16}"), "overlaps field x"),
            (field("{name: x, offset: 0, kind: u8, default: 300}"), "does not fit 1 byte"),
            (field("{name: x, offset: 0, kind: u8, max: 256}"), "does not fit 1 byte"),
            (field("{name: x, offset: 0, kind: int, min: 5, max: 1}"), "is empty"),
            (field("{name: x, offset: 0, kind: f32, min: \"0x3F800000\"}"), "not raw bits"),
            (buffer("fill: 256"), "does not fit 8 bits"),
            ("  - {name: a, kind: int, fill: 1}\n".into(), "fill does nothing"),
            ("  - {name: a, kind: int, size: 4}\n".into(), "size and fields belong"),
            ("  - {name: a, kind: ptr, to: item, default: 0}\n".into(), "default does nothing"),
            ("  - {name: a, kind: global, address: 0x00402000, size: 4, reg: eax}\n".into(), "reg does nothing"),
            ("  - {name: item, kind: int}\n".into(), "two arguments are named"),
        ];
        for (line, needle) in bad {
            let text = format!("{head}{line}{tail}");
            let e = refused(&text);
            // the duplicated name is reported at its second use
            let at = if needle == "two arguments are named" { 6 } else { 5 };
            assert!(e.starts_with(&format!("spec line {at}: ")) && e.contains(needle), "want line {at} and {needle:?}: {e}\n{text}");
        }
    }

    #[test]
    fn a_value_that_would_be_lost_is_refused_naming_its_line() {
        let spec = |args: &str, rest: &str| format!("function: 0x00401060\nconvention: cdecl\nfpu_cw: 0x027F\nargs: [{args}]\ncapture: [eax]\n{rest}");
        let int = "{name: a, kind: int}";
        let bad: Vec<(String, u32, &str)> = vec![
            (spec("{name: a, kind: int, reg: eax}, {name: b, kind: int, reg: eax}", "cases: [{}]\n"), 4, "already in eax"),
            (spec("{name: g, kind: global, address: 0x00402000, size: 4}", "cases:\n  - {}\n  - {g: null}\n"), 8, "cannot be null"),
            (spec(int, "cases:\n  - {}\n  - {a: 0x100000000}\n"), 8, "does not fit 4 byte"),
            (spec(int, "cases:\n  - [-2147483649]\n"), 7, "does not fit 4 byte"),
            (spec("{name: a, kind: f32}", "cases:\n  - {a: 1.0e300}\n"), 7, "does not fit an f32"),
            (spec("{name: o, kind: in, size: 4, fields: [{name: x, offset: 0, kind: u8}]}", "cases:\n  - o:\n      x: 256\n"), 8, "does not fit 1 byte"),
            (spec(int, "cases: [{}]\npoke:\n  - {address: 0x00402000, bytes: \"00\"}\n  - {address: 0x00402000, bytes: \"01\"}\n"), 9, "earlier poke"),
            (spec("{name: g, kind: global, address: 0x00402000, size: 4}", "cases: [{}]\npoke:\n  - {address: 0x00402002, bytes: \"00\"}\n"), 8, "the global g"),
            (spec(int, "cases: [{}]\nwin32: {tick: 5}\n"), 7, "GetTickCount"),
            (spec(int, "cases: [{}]\nimports: []\nthread: {fls: {1: 2}}\n"), 8, "FlsGetValue"),
            (spec(int, "cases: [{}]\ndump: nothing.dmp\n"), 7, "nothing in the spec reads a dump"),
            (spec(int, "cases: [{}]\nthread: {tls_slots: {3: 1}, teb: {0xE1C: 2}}\n"), 7, "is TLS slot 3"),
            (spec(int, "cases: [{}]\nallocator: {kind: bump, entries: [{at: 0x00401300, op: free, ptr: eax, size: eax}]}\n"), 7, "reads no size"),
        ];
        for (text, line, needle) in bad {
            let e = refused(&text);
            assert!(e.starts_with(&format!("spec line {line}: ")) && e.contains(needle), "want line {line} and {needle:?}: {e}\n{text}");
        }
    }

    /// `op` run on two 16-byte operands in `xmm0` and `xmm1` (or memory), the result captured.
    fn sse_spec(prefix: &[u8], op: u8, mem: bool, a: [u8; 16], b: [u8; 16]) -> String {
        // mov eax,[esp+4]; mov ecx,[esp+8]; mov edx,[esp+12]; movups xmm0,[eax]; movups xmm1,[ecx]
        let mut code = vec![0x8B, 0x44, 0x24, 0x04, 0x8B, 0x4C, 0x24, 0x08, 0x8B, 0x54, 0x24, 0x0C, 0x0F, 0x10, 0x00, 0x0F, 0x10, 0x09];
        code.extend_from_slice(prefix);
        // op xmm0,xmm1 or op xmm0,[ecx]; movups [edx],xmm0; ret
        code.extend_from_slice(&[0x0F, op, if mem { 0x01 } else { 0xC1 }, 0x0F, 0x11, 0x02, 0xC3]);
        let hex = mercs2_formats::fn_vectors::encode_hex;
        spec_at(
            0x0040_1600,
            &format!("poke: [{{address: 0x00401600, bytes: \"{}\"}}]\n", hex(&code)),
            "{name: a, kind: in, size: 16}, {name: b, kind: in, size: 16}, {name: o, kind: out, size: 16}",
            "\"out:o\"",
            &format!("[[\"{}\", \"{}\"]]", hex(&a), hex(&b)),
        )
    }

    #[test]
    fn two_nans_of_opposite_sign_are_marked_exactly_where_the_emulator_is_not_the_processor() {
        for (prefix, width) in [(&[0xF3u8][..], 4usize), (&[0xF2], 8), (&[], 4), (&[0x66], 8)] {
            let nan = |negative: bool| {
                let mut b = [0u8; 16];
                let v: u64 = if width == 4 { 0x7FC0_0000 } else { 0x7FF8_0000_0000_0000 };
                let v = v | (u64::from(negative) << (8 * width - 1));
                b[..width].copy_from_slice(&v.to_le_bytes()[..width]);
                b
            };
            // add, mul, sub, div return the first operand on a processor; min and max the second
            for (op, keeps_first) in [(0x58u8, true), (0x59, true), (0x5C, true), (0x5E, true), (0x5D, false), (0x5F, false)] {
                for mem in [false, true] {
                    for (first, second) in [(true, false), (false, true), (true, true), (false, false)] {
                        let text = sse_spec(prefix, op, mem, nan(first), nan(second));
                        let (t, c) = run_spec(&text);
                        assert_eq!(c.returned, 1, "{t}");
                        let v = Vectors::parse(&t).unwrap();
                        let processor = if keeps_first { first } else { second };
                        let emulator = v.cases[0].outputs[0][width - 1] & 0x80 != 0;
                        let kinds: Vec<MarkKind> = v.marks(0).iter().map(|m| m.kind).collect();
                        let want = if emulator != processor { vec![MarkKind::SseNanTie] } else { Vec::new() };
                        assert_eq!(kinds, want, "prefix {prefix:?} op {op:#x} mem {mem} signs {first} {second}: {t}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_other_x87_two_operand_instructions_are_marked_where_the_result_is_not_the_rules() {
        // st0 = a, st1 = b; (opcode after D9). What the emulator returns depends on the host for some of these, so the
        // test reads it from the row and expects the mark that goes with it.
        for op in [0xF3u8, 0xFD, 0xF1, 0xF9, 0xF8, 0xF5] {
            // larger, smaller and equal payloads, both signs
            for (a, b) in [(1u32, 0u32), (0, 1), (0, 0)] {
                for (sa, sb) in [(false, false), (false, true), (true, false), (true, true)] {
                    let nan = |negative: bool, payload: u32| 0x7FC0_0000 | payload | (u32::from(negative) << 31);
                    // fld dword [esp+8]; fld dword [esp+4]; <op>; ret
                    let code = format!("d9442408d9442404d9{op:02x}c3");
                    let text = spec_at(
                        0x0040_1600,
                        &format!("poke: [{{address: 0x00401600, bytes: \"{code}\"}}]\n"),
                        "{name: a, kind: f32}, {name: b, kind: f32}",
                        "st0",
                        &format!("[[\"0x{:08x}\", \"0x{:08x}\"]]", nan(sa, a), nan(sb, b)),
                    );
                    let (t, c) = run_spec(&text);
                    assert_eq!(c.returned, 1, "{t}");
                    let v = Vectors::parse(&t).unwrap();
                    let kinds: Vec<MarkKind> = v.marks(0).iter().map(|m| m.kind).collect();
                    // the 80-bit form of the operand the x87 rule keeps: the larger significand
                    let (negative, payload) = if a >= b { (sa, a) } else { (sb, b) };
                    let mut rule = ((0xC000_0000_0000_0000u64) | u64::from(payload) << 40).to_le_bytes().to_vec();
                    rule.extend_from_slice(&(0x7FFFu16 | u16::from(negative) << 15).to_le_bytes());
                    let want = if a == b && sa != sb {
                        vec![MarkKind::X87NanTie]
                    } else if v.cases[0].outputs[0] != rule {
                        vec![MarkKind::X87NanPick]
                    } else {
                        Vec::new()
                    };
                    // the host-maths mark is another test's matter
                    let kinds: Vec<MarkKind> = kinds.into_iter().filter(|k| !matches!(k, MarkKind::X87HostMaths(_))).collect();
                    assert_eq!(kinds, want,"D9 {op:02X} a {sa} {a} b {sb} {b}: {t}");
                }
            }
        }
    }

    /// `fld [second]; fld [first]; <code>; ret` over two numbers, `st0` captured: the marks' kinds and `st0`'s bytes.
    fn x87_marks(kind: &str, code: &str, first: &str, second: &str) -> (Vec<MarkKind>, Vec<u8>) {
        let load = if kind == "f32" { "d9442408d9442404" } else { "dd44240cdd442404" };
        let text = spec_at(
            0x0040_1600,
            &format!("poke: [{{address: 0x00401600, bytes: \"{load}{code}c3\"}}]\n"),
            &format!("{{name: a, kind: {kind}}}, {{name: b, kind: {kind}}}"),
            "st0",
            &format!("[[\"{first}\", \"{second}\"]]"),
        );
        let (t, c) = run_spec(&text);
        assert_eq!(c.returned, 1, "{t}");
        let v = Vectors::parse(&t).unwrap();
        assert_eq!(v.is_evidence(0), v.marks(0).is_empty(), "{t}");
        (v.marks(0).iter().map(|m| m.kind).collect(), v.cases[0].outputs[0].clone())
    }

    #[test]
    fn a_row_that_ran_host_maths_is_not_evidence_whatever_its_operands() {
        use mercs2_formats::fn_vectors::HostMaths;
        for (code, i) in [
            ("d9f3", HostMaths::Fpatan),
            ("d9f1", HostMaths::Fyl2x),
            ("d9f9", HostMaths::Fyl2xp1),
            ("d9f8", HostMaths::Fprem),
            ("d9f5", HostMaths::Fprem1),
            ("d9f0", HostMaths::F2xm1),
            ("d9f2", HostMaths::Fptan),
            ("d9fe", HostMaths::Fsin),
            ("d9ff", HostMaths::Fcos),
            ("d9fb", HostMaths::Fsincos),
        ] {
            assert_eq!(x87_marks("f32", code, "0.5", "0.25").0, [MarkKind::X87HostMaths(i)], "{code}");
        }
        // soft-float in the emulator: fsqrt, fscale, frndint, fxtract, faddp, fmulp, fdivp, and no instruction at all
        for code in ["d9fa", "d9fd", "d9fc", "d9f4", "dec1", "dec9", "def9", ""] {
            assert_eq!(x87_marks("f32", code, "0.5", "0.25").0, [], "{code}");
        }
    }

    #[test]
    fn an_fyl2x_the_emulator_does_not_perform_is_marked_too() {
        use mercs2_formats::fn_vectors::HostMaths;
        for (code, i) in [("d9f1", HostMaths::Fyl2x), ("d9f9", HostMaths::Fyl2xp1)] {
            for first in ["-2.0", "0x7FC00000"] {
                let (marks, st0) = x87_marks("f32", code, first, "3.0");
                assert!(marks.contains(&MarkKind::X87HostMaths(i)), "{code} {first}: {marks:?}");
                // a processor pops the stack here; the emulator leaves the operand on top
                let top = st0[9] & 0x7F == 0x7F && st0[8] == 0xFF;
                let minus_two = st0 == [0, 0, 0, 0, 0, 0, 0, 0x80, 0x00, 0xC0];
                assert!(if first == "-2.0" { minus_two } else { top }, "{code} {first}: {st0:02x?}");
            }
        }
    }

    #[test]
    fn fprem_is_not_exact_in_the_emulator_even_for_doubles() {
        // 3 + 2^-51 over 1 + 2^-52: the true quotient is just under 3, so `fprem` leaves x - 2y, about 1. The emulator
        // rounds the quotient to 3 before it truncates it and leaves x - 3y, a negative number, which `fprem` never
        // does for a positive dividend (how small a negative depends on whether the host fuses the multiply and subtract)
        let (marks, st0) = x87_marks("f64", "d9f8", "0x4008000000000001", "0x3FF0000000000001");
        assert_eq!(st0[9] & 0x80, 0x80, "the emulator's answer is negative: {st0:02x?}");
        assert_eq!(marks, [MarkKind::X87HostMaths(mercs2_formats::fn_vectors::HostMaths::Fprem)]);
    }

    #[test]
    fn a_stub_records_the_registers_its_declaration_names() {
        // mov eax,0x11; mov edx,0x22; push 0x33; mov esi,0x0D200000; call esi; ret
        let text = spec_at(
            0x0040_1600,
            "poke: [{address: 0x00401600, bytes: \"b811000000ba220000006a33be0000200dffd6c3\"}]\n\
             stubs: [{name: set, convention: stdcall, args: [{name: voice, reg: eax}, {name: deck, reg: edx}, {name: flag}], returns: 0}]\n",
            "",
            "calls",
            "[[]]",
        );
        let (t, c) = run_spec(&text);
        assert_eq!(c.returned, 1, "{t}");
        let v = Vectors::parse(&t).unwrap();
        assert_eq!(v.header("stub_regs"), Some("0 set voice=eax,deck=edx"), "{t}");
        let calls = v.calls(0, 0).unwrap();
        let got: Vec<(Option<&str>, u32)> = calls[0].args.iter().map(|a| (a.reg.as_deref(), a.word)).collect();
        assert_eq!(got, [(Some("eax"), 0x11), (Some("edx"), 0x22), (None, 0x33)], "{t}");
    }
}
