//! Reader of a vectors file: what `mercs2_probe fn-vectors` wrote after running one function of the
//! original exe on a list of input cases in an emulator, so a port test can run the same cases through
//! the Rust and compare.
//!
//! Text, one case per line, fields separated by TAB. Header lines start with `# ` and hold `key: value`
//! (`image_sha256`, `function`, `spec_sha256`, `convention`, `fpu_cw`, `args`, `captures`, `tool`).
//! A row is `index  end  detail  inputs  outputs`:
//!
//! * `end` is `returned`, `badstack` (it returned with a stack pointer the declared convention does not
//!   leave), `fault`, `left` (control went to an address outside the image) or `limit`;
//! * `inputs` is one hex byte string per argument slot of the header's `args`, joined by `,`, each
//!   little-endian as the emulator held it (an `int` is 4 bytes, an `f32` 4, an `f64` 8, a buffer its
//!   bytes); a buffer argument the case passed as NULL is `null` (read as no bytes), an `out` buffer is
//!   empty;
//! * `outputs` is one hex byte string per entry of the header's `captures`, joined by `,`, and `-` for a
//!   case that neither returned nor came back with a bad stack.
//!
//! A spec that asks for services (imports, libraries, SecuROM slots, a thread block) adds header lines and no row
//! fields, so a reader that ignores unknown header keys reads the file as before:
//!
//! * `# imports:` the models and libraries the spec made available; `# library:` each mapped module's base, size,
//!   sha256 and source dump; `# services:` the fixed values of the Windows models; `# slots:` the census and dump;
//! * `# via: <cases> | <what>` what the listed cases ran through: [`Vectors::via`];
//! * `# nan: <cases> | <kind>@0x<address>` the cases that met a place where the emulator is not the processor:
//!   [`Vectors::marks`] and [`Vectors::is_evidence`] (see [`MarkKind`]). Every spec gets these lines, services or not.
//!
//! * `# stub: <index> <name> at=0x<address> args=<name>:word|<N>,…` a recording stub the spec declared, and the output
//!   of a `calls` / `calls:<stub>` capture, which lists the calls the stubs received in call order:
//!   [`Vectors::stubs`], [`Vectors::calls`], [`decode_calls`];
//! * `# stub_regs: <index> <name> <arg>=<register>,…` one line per stub that records arguments from registers the spec
//!   named with `reg:` (their words are in the `calls` output like any other): [`StubArgDecl::reg`], [`RecordedArg::reg`];
//! * `# stub_args: <index> <name> checked ret=<bytes> at=0x<function>` / `# stub_args: <index> <name> unchecked <reason>` one line per
//!   recording stub: whether the tool could check the stub's declared argument count against the exe (a stub standing at a
//!   function of the exe is checked against that function's `ret`); an `unchecked` stub's count is its spec author's word
//!   alone, because a callee cannot always see how many arguments its caller pushed: [`Vectors::stub_arg_checks`];
//! * `# dump_map: <name> address=0x… size=0x… sha256=… pages_not_captured=N dump=<label> dump_sha256=…` a range of
//!   the memory dump the spec mapped at its original addresses (what the function ran against: the bytes' hash).
//!
//! * `# fpsw: emulator …` a spec that captures `fpsw` gets this line: the x87 status word's exception flags are QEMU's,
//!   not a processor's (an inexact result does not set the precision flag), so a test must not compare them.
//!
//! `<cases>` is a list like `0-3,7`. Only `std`; the file is meant to be read by a test with
//! `Vectors::parse(include_str!(…))`.

/// How a case ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Returned,
    BadStack,
    Fault,
    Left,
    Limit,
}

impl End {
    pub fn parse(s: &str) -> Result<End, String> {
        Ok(match s {
            "returned" => End::Returned,
            "badstack" => End::BadStack,
            "fault" => End::Fault,
            "left" => End::Left,
            "limit" => End::Limit,
            other => return Err(format!("no case end {other:?}")),
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            End::Returned => "returned",
            End::BadStack => "badstack",
            End::Fault => "fault",
            End::Left => "left",
            End::Limit => "limit",
        }
    }
}

/// One case of a vectors file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Case {
    pub index: u32,
    pub end: End,
    pub detail: String,
    pub inputs: Vec<Vec<u8>>,
    pub outputs: Vec<Vec<u8>>,
}

impl Case {
    /// Input `i` as a 32-bit word.
    pub fn input_u32(&self, i: usize) -> u32 {
        word(&self.inputs[i])
    }
    pub fn input_f32(&self, i: usize) -> f32 {
        f32::from_bits(self.input_u32(i))
    }
    pub fn input_f64(&self, i: usize) -> f64 {
        f64::from_bits(u64::from_le_bytes(self.inputs[i][..8].try_into().expect("an f64 input is 8 bytes")))
    }
    /// Output `i` as a 32-bit word (`eax`, `ecx`, `edx` captures).
    pub fn output_u32(&self, i: usize) -> u32 {
        word(&self.outputs[i])
    }
    pub fn output_f32(&self, i: usize) -> f32 {
        f32::from_bits(self.output_u32(i))
    }
}

fn word(b: &[u8]) -> u32 {
    u32::from_le_bytes(b[..4].try_into().expect("a word is 4 bytes"))
}

/// A parsed vectors file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vectors {
    pub header: Vec<(String, String)>,
    pub cases: Vec<Case>,
}

pub fn encode_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn decode_hex(s: &str) -> Result<Vec<u8>, String> {
    if !s.len().is_multiple_of(2) {
        return Err(format!("odd-length hex {s:?}"));
    }
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(|e| format!("{s:?}: {e}"))).collect()
}

fn list(s: &str) -> Result<Vec<Vec<u8>>, String> {
    if s == "-" || s.is_empty() {
        return Ok(Vec::new());
    }
    s.split(',').map(|f| if f == "null" { Ok(Vec::new()) } else { decode_hex(f) }).collect()
}

impl Vectors {
    pub fn parse(text: &str) -> Result<Vectors, String> {
        let mut header = Vec::new();
        let mut cases = Vec::new();
        for (n, line) in text.lines().enumerate() {
            if let Some(h) = line.strip_prefix("# ") {
                if let Some((k, v)) = h.split_once(": ") {
                    header.push((k.to_string(), v.to_string()));
                }
                continue;
            }
            if line.is_empty() {
                continue;
            }
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() != 5 {
                return Err(format!("line {}: {} fields, want 5", n + 1, f.len()));
            }
            cases.push(Case {
                index: f[0].parse().map_err(|e| format!("line {}: index {:?}: {e}", n + 1, f[0]))?,
                end: End::parse(f[1])?,
                detail: f[2].to_string(),
                inputs: list(f[3])?,
                outputs: list(f[4])?,
            });
        }
        Ok(Vectors { header, cases })
    }

    pub fn header(&self, key: &str) -> Option<&str> {
        self.header.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    /// The marks of case `index`: the places where the emulator is not the processor (see [`MarkKind`]). A marked
    /// case is not evidence for a port that follows the processor.
    pub fn marks(&self, index: u32) -> Vec<Mark> {
        let mut out = Vec::new();
        for (k, v) in &self.header {
            if k != "nan" {
                continue;
            }
            let Some((cases, what)) = v.split_once(" | ") else { continue };
            if !case_list_has(cases, index) {
                continue;
            }
            let Some((kind, at)) = what.split_once("@0x") else { continue };
            if let (Some(kind), Ok(at)) = (MarkKind::parse(kind), u32::from_str_radix(at.trim(), 16)) {
                out.push(Mark { kind, at });
            }
        }
        out
    }

    /// Whether case `index` is free of every mark.
    pub fn is_evidence(&self, index: u32) -> bool {
        self.marks(index).is_empty()
    }

    /// The recording stubs the spec declared, from the `# stub:` header lines (see [`StubDecl`]).
    pub fn stubs(&self) -> Result<Vec<StubDecl>, String> {
        let mut stubs: Vec<StubDecl> = self.header.iter().filter(|(k, _)| k == "stub").map(|(_, v)| StubDecl::parse(v)).collect::<Result<_, _>>()?;
        for (_, line) in self.header.iter().filter(|(k, _)| k == "stub_regs") {
            let bad = || format!("stub_regs line {line:?}: want `<index> <name> <arg>=<register>,...` naming arguments of a declared stub");
            let mut f = line.split(' ');
            let (Some(index), Some(name), Some(list), None) = (f.next(), f.next(), f.next(), f.next()) else { return Err(bad()) };
            let index: u32 = index.parse().map_err(|_| bad())?;
            let stub = stubs.iter_mut().find(|s| s.index == index && s.name == name).ok_or_else(bad)?;
            for pair in list.split(',') {
                let (arg, reg) = pair.split_once('=').ok_or_else(bad)?;
                stub.args.iter_mut().find(|a| a.name == arg).ok_or_else(bad)?.reg = Some(reg.to_string());
            }
        }
        Ok(stubs)
    }

    /// What the tool could establish about each stub's argument count, from the `# stub_args:` header lines (see
    /// [`StubArgCheck`]). A stub with `checked_ret: None` has the argument count its spec's author gave and nothing else.
    pub fn stub_arg_checks(&self) -> Result<Vec<StubArgCheck>, String> {
        self.header.iter().filter(|(k, _)| k == "stub_args").map(|(_, v)| StubArgCheck::parse(v)).collect()
    }

    /// The calls a recording stub received in case `index`, in call order, decoded from output `output` (a `calls` or
    /// `calls:<stub>` capture). A case that did not return has no outputs and so no calls.
    pub fn calls(&self, index: usize, output: usize) -> Result<Vec<RecordedCall>, String> {
        let case = self.cases.get(index).ok_or_else(|| format!("no case {index}"))?;
        let bytes = case.outputs.get(output).ok_or_else(|| format!("case {index} has no output {output} (it did not return)"))?;
        decode_calls(&self.stubs()?, bytes)
    }

    /// What case `index` ran through: the models, library code, thread-block and TLS words, allocator blocks and
    /// SecuROM slots the `# via:` lines list for it.
    pub fn via(&self, index: u32) -> Vec<&str> {
        self.header
            .iter()
            .filter(|(k, _)| k == "via")
            .filter_map(|(_, v)| v.split_once(" | ").filter(|(cases, _)| case_list_has(cases, index)).map(|(_, what)| what))
            .collect()
    }
}

/// One argument of a recording stub: a 32-bit word, and when `bytes` is not 0 the `bytes` bytes the word points to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StubArgDecl {
    pub name: String,
    pub bytes: u32,
    /// The register the spec named for it (`eax`, `edx`, …); `None` for a stack word and for the `ecx` / `edx` a
    /// `thiscall` or `fastcall` convention gives by itself.
    pub reg: Option<String>,
}

/// A recording stub of the spec, as the header line `# stub: <index> <name> at=0x<address> args=<name>:word,<name>:<N>`
/// declares it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StubDecl {
    pub index: u32,
    pub name: String,
    pub at: u32,
    pub args: Vec<StubArgDecl>,
}

impl StubDecl {
    pub fn parse(v: &str) -> Result<StubDecl, String> {
        let bad = || format!("stub line {v:?}: want `<index> <name> at=0x<address> args=<name>:word|<bytes>,...`");
        let f: Vec<&str> = v.split(' ').collect();
        if f.len() != 4 {
            return Err(bad());
        }
        let index = f[0].parse().map_err(|_| bad())?;
        let at = u32::from_str_radix(f[2].strip_prefix("at=0x").ok_or_else(bad)?, 16).map_err(|_| bad())?;
        let list = f[3].strip_prefix("args=").ok_or_else(bad)?;
        let mut args = Vec::new();
        for a in list.split(',').filter(|a| !a.is_empty()) {
            let (name, w) = a.split_once(':').ok_or_else(bad)?;
            let bytes = if w == "word" { 0 } else { w.parse().map_err(|_| bad())? };
            args.push(StubArgDecl { name: name.to_string(), bytes, reg: None });
        }
        Ok(StubDecl { index, name: f[1].to_string(), at, args })
    }
}

/// Whether the tool could check a recording stub's declared argument count, as the header line
/// `# stub_args: <index> <name> checked ret=<bytes> at=0x<function>` or `# stub_args: <index> <name> unchecked <reason>` says.
///
/// `checked`: the stub stands at the address of a function of the exe whose every `ret` pops `<bytes>`, and the spec's
/// declaration (the bytes the stub pops, and for a callee-cleans convention its argument words) agrees with it. `unchecked`:
/// nothing in the exe says how many arguments the call passes (a vtable slot with no function behind it, or a caller-cleans
/// function whose plain `ret` does not say), so the count is the spec author's word and a call that pushed another number of
/// arguments is not detected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StubArgCheck {
    pub index: u32,
    pub name: String,
    /// The bytes the function's `ret` pops, when the count was checked.
    pub checked_ret: Option<u32>,
    /// The function the declaration was checked against.
    pub function: Option<u32>,
    /// Why the count could not be checked; empty when it was.
    pub reason: String,
}

impl StubArgCheck {
    pub fn parse(v: &str) -> Result<StubArgCheck, String> {
        let bad = || format!("stub_args line {v:?}: want `<index> <name> checked ret=<bytes> at=0x<function>` or `<index> <name> unchecked <reason>`");
        let f: Vec<&str> = v.splitn(4, ' ').collect();
        if f.len() < 4 {
            return Err(bad());
        }
        let (index, name) = (f[0].parse().map_err(|_| bad())?, f[1].to_string());
        match f[2] {
            "checked" => {
                let (ret, at) = f[3].split_once(" at=0x").ok_or_else(bad)?;
                let ret = ret.strip_prefix("ret=").ok_or_else(bad)?.parse().map_err(|_| bad())?;
                let function = u32::from_str_radix(at, 16).map_err(|_| bad())?;
                Ok(StubArgCheck { index, name, checked_ret: Some(ret), function: Some(function), reason: String::new() })
            }
            "unchecked" => Ok(StubArgCheck { index, name, checked_ret: None, function: None, reason: f[3].to_string() }),
            _ => Err(bad()),
        }
    }
}

/// One argument of a recorded call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedArg {
    pub name: String,
    /// The 32-bit value the call passed (a pointer is the emulator's address).
    pub word: u32,
    /// The bytes behind the word, when the stub declared `bytes`; empty otherwise.
    pub bytes: Vec<u8>,
    /// The register the word was read from, as [`StubArgDecl::reg`].
    pub reg: Option<String>,
}

/// One call a recording stub received.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedCall {
    pub stub: String,
    /// The address the call returns to, in the exe.
    pub from: u32,
    pub args: Vec<RecordedArg>,
}

/// Decode a `calls` output. The bytes are `u32 count`, then per call `u32 stub index`, `u32 return address`, and per
/// argument of that stub `u32 word` followed, where the stub declared `bytes`, by that many bytes (all little-endian).
pub fn decode_calls(stubs: &[StubDecl], b: &[u8]) -> Result<Vec<RecordedCall>, String> {
    let mut at = 0usize;
    let mut take = |n: usize| -> Result<&[u8], String> {
        let s = b.get(at..at + n).ok_or_else(|| format!("calls output ends at byte {at}, wanted {n} more"))?;
        at += n;
        Ok(s)
    };
    let w = |s: &[u8]| u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
    let count = w(take(4)?);
    let mut out = Vec::new();
    for _ in 0..count {
        let idx = w(take(4)?);
        let from = w(take(4)?);
        let stub = stubs.iter().find(|s| s.index == idx).ok_or_else(|| format!("a call names stub {idx}, which the header does not declare"))?;
        let mut args = Vec::new();
        for a in &stub.args {
            let word = w(take(4)?);
            let bytes = if a.bytes == 0 { Vec::new() } else { take(a.bytes as usize)?.to_vec() };
            args.push(RecordedArg { name: a.name.clone(), word, bytes, reg: a.reg.clone() });
        }
        out.push(RecordedCall { stub: stub.name.clone(), from, args });
    }
    if at != b.len() {
        return Err(format!("calls output has {} bytes after its last call", b.len() - at));
    }
    Ok(out)
}

/// Where the emulator differs from what the processor does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MarkKind {
    /// `fld m32` / `fld m64` of a signalling NaN: the emulator keeps the bits, a processor quiets the NaN.
    X87SignallingLoad,
    /// An SSE arithmetic instruction with two NaN operands of different payloads: the emulator keeps the larger
    /// significand (the x87 rule), the manual says SSE keeps the first operand.
    SseTwoNans,
    /// An x87 instruction of two operands (arithmetic, `fpatan`, `fscale`, `fyl2x`, `fprem`) with two NaN operands of
    /// the same significand and opposite signs. The manual does not say which a processor keeps and no hardware run
    /// has established it, so the emulator's choice is not evidence.
    X87NanTie,
    /// An SSE add, subtract, multiply, divide, `min` or `max` of two NaNs with the same significand and opposite signs,
    /// where the emulator did not return the operand a processor returns (the first; the second for `min` and `max`).
    SseNanTie,
    /// `fpatan`, `fscale`, `fyl2x`, `fyl2xp1`, `fprem` or `fprem1` of two quiet NaNs, where the emulator did not leave
    /// the NaN with the larger significand (sign and payload), which the x87 rule keeps. The emulator computes most of
    /// these in the host's floating point, so which cases earn this mark differs between hosts.
    X87NanPick,
    /// An x87 instruction ran that the emulator computes in the host's `double` arithmetic and maths library, whatever
    /// its operands. What it left is that host's 53-bit result, not a processor's 80-bit one: a port that agrees with it
    /// bit for bit may be agreeing with the same library. The kind says which instruction.
    X87HostMaths(HostMaths),
}

/// The x87 instructions the emulator computes through the host's floating point.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum HostMaths {
    Fpatan,
    Fyl2x,
    Fyl2xp1,
    Fprem,
    Fprem1,
    F2xm1,
    Fptan,
    Fsin,
    Fcos,
    Fsincos,
}

impl HostMaths {
    pub const ALL: [HostMaths; 10] = [
        HostMaths::Fpatan,
        HostMaths::Fyl2x,
        HostMaths::Fyl2xp1,
        HostMaths::Fprem,
        HostMaths::Fprem1,
        HostMaths::F2xm1,
        HostMaths::Fptan,
        HostMaths::Fsin,
        HostMaths::Fcos,
        HostMaths::Fsincos,
    ];

    /// The instruction's mnemonic.
    pub fn instruction(self) -> &'static str {
        &self.mark_name()["x87-host-maths:".len()..]
    }

    fn mark_name(self) -> &'static str {
        match self {
            HostMaths::Fpatan => "x87-host-maths:fpatan",
            HostMaths::Fyl2x => "x87-host-maths:fyl2x",
            HostMaths::Fyl2xp1 => "x87-host-maths:fyl2xp1",
            HostMaths::Fprem => "x87-host-maths:fprem",
            HostMaths::Fprem1 => "x87-host-maths:fprem1",
            HostMaths::F2xm1 => "x87-host-maths:f2xm1",
            HostMaths::Fptan => "x87-host-maths:fptan",
            HostMaths::Fsin => "x87-host-maths:fsin",
            HostMaths::Fcos => "x87-host-maths:fcos",
            HostMaths::Fsincos => "x87-host-maths:fsincos",
        }
    }
}

impl MarkKind {
    pub fn name(self) -> &'static str {
        match self {
            MarkKind::X87SignallingLoad => "x87-snan-load",
            MarkKind::SseTwoNans => "sse-two-nans",
            MarkKind::X87NanTie => "x87-nan-tie",
            MarkKind::SseNanTie => "sse-nan-tie",
            MarkKind::X87NanPick => "x87-nan-pick",
            MarkKind::X87HostMaths(i) => i.mark_name(),
        }
    }

    pub fn parse(s: &str) -> Option<MarkKind> {
        if let Some(i) = HostMaths::ALL.into_iter().find(|i| i.mark_name() == s.trim()) {
            return Some(MarkKind::X87HostMaths(i));
        }
        Some(match s.trim() {
            "x87-snan-load" => MarkKind::X87SignallingLoad,
            "sse-two-nans" => MarkKind::SseTwoNans,
            "x87-nan-tie" => MarkKind::X87NanTie,
            "sse-nan-tie" => MarkKind::SseNanTie,
            "x87-nan-pick" => MarkKind::X87NanPick,
            _ => return None,
        })
    }
}

/// One mark of a case: what happened and the address of the instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    pub kind: MarkKind,
    pub at: u32,
}

/// `0-3,7,9-10` as a set of case indexes.
pub fn case_list_has(list: &str, index: u32) -> bool {
    list.split(',').any(|part| match part.trim().split_once('-') {
        Some((a, b)) => matches!((a.parse::<u32>(), b.parse::<u32>()), (Ok(a), Ok(b)) if a <= index && index <= b),
        None => part.trim().parse::<u32>() == Ok(index),
    })
}

/// Case indexes as the shortest `a-b,c` list.
pub fn case_list(indexes: &[u32]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < indexes.len() {
        let mut j = i;
        while j + 1 < indexes.len() && indexes[j + 1] == indexes[j] + 1 {
            j += 1;
        }
        out.push(if j == i { indexes[i].to_string() } else { format!("{}-{}", indexes[i], indexes[j]) });
        i = j + 1;
    }
    out.join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_parses_into_cases() {
        let text = "# fn-vectors: 1\n# function: 0x00407bc0\n0\treturned\t-\t0100000000\t05000000,00\n1\tfault\tread 0x10 at 0x401000: mov eax, [ecx]\t0200\t-\n";
        let v = Vectors::parse(text).unwrap();
        assert_eq!(v.header("function"), Some("0x00407bc0"));
        assert_eq!(v.cases.len(), 2);
        assert_eq!(v.cases[0].end, End::Returned);
        assert_eq!(v.cases[0].outputs, vec![vec![5, 0, 0, 0], vec![0]]);
        assert_eq!(v.cases[0].input_u32(0), 1);
        assert_eq!(v.cases[1].end, End::Fault);
        assert!(v.cases[1].outputs.is_empty());
    }

    #[test]
    fn marks_and_via_lines_are_header_lines_an_old_reader_ignores() {
        let text = "# fn-vectors: 1\n# nan: 0-1,5 | x87-snan-load@0x00401234\n# nan: 5 | sse-two-nans@0x00401240\n# via: 0-9 | EnterCriticalSectionx2\n0\treturned\t-\t01000000\t00\n5\treturned\t-\t01000000\t00\n";
        let v = Vectors::parse(text).unwrap();
        assert_eq!(v.cases.len(), 2);
        assert_eq!(v.marks(0), vec![Mark { kind: MarkKind::X87SignallingLoad, at: 0x0040_1234 }]);
        assert_eq!(v.marks(5).len(), 2);
        assert!(v.marks(3).is_empty() && v.is_evidence(3) && !v.is_evidence(5));
        assert_eq!(v.via(7), vec!["EnterCriticalSectionx2"]);
        assert_eq!(case_list(&[0, 1, 2, 5, 7, 8]), "0-2,5,7-8");
        assert!(case_list_has("0-2,5,7-8", 8) && !case_list_has("0-2,5,7-8", 6));
    }

    #[test]
    fn a_null_pointer_input_reads_as_no_bytes() {
        let v = Vectors::parse("0\treturned\t-\t01000000,null,,0a\t00\n").unwrap();
        assert_eq!(v.cases[0].inputs, vec![vec![1, 0, 0, 0], vec![], vec![], vec![10]]);
    }

    #[test]
    fn recorded_calls_decode_against_the_stub_header() {
        let stubs = vec![StubDecl::parse("0 hit at=0x0d200000 args=this:word,rec:4").unwrap()];
        let mut b = 1u32.to_le_bytes().to_vec();
        b.extend_from_slice(&[0, 0, 0, 0]);
        b.extend_from_slice(&0x0040_1234u32.to_le_bytes());
        b.extend_from_slice(&0x0E00_0100u32.to_le_bytes());
        b.extend_from_slice(&0x0E00_0200u32.to_le_bytes());
        b.extend_from_slice(&[1, 2, 3, 4]);
        let calls = decode_calls(&stubs, &b).unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!((calls[0].stub.as_str(), calls[0].from), ("hit", 0x0040_1234));
        assert_eq!(calls[0].args[0].word, 0x0E00_0100);
        assert_eq!(calls[0].args[1].bytes, vec![1, 2, 3, 4]);
        b.push(0);
        assert!(decode_calls(&stubs, &b).is_err(), "bytes after the last call are an error");
        assert!(decode_calls(&stubs, &b[..10]).is_err(), "a short output is an error");
    }

    #[test]
    fn a_register_argument_of_a_stub_is_handed_to_the_test_with_its_register() {
        let text = "# stub: 0 sounds at=0x00840310 args=obj:word,flag:word\n# stub_regs: 0 sounds obj=eax\n\
                    0\treturned\t-\t-\t01000000000000004ac4830088ab000001000000\n";
        let v = Vectors::parse(text).unwrap();
        assert_eq!(v.stubs().unwrap()[0].args.iter().map(|a| a.reg.as_deref()).collect::<Vec<_>>(), vec![Some("eax"), None]);
        let calls = v.calls(0, 0).unwrap();
        assert_eq!((calls[0].args[0].reg.as_deref(), calls[0].args[0].word), (Some("eax"), 0xAB88));
        assert_eq!((calls[0].args[1].reg.as_deref(), calls[0].args[1].word), (None, 1));
        for bad in ["0 sounds nothing=eax", "1 sounds obj=eax", "0 other obj=eax", "0 sounds obj"] {
            let text = format!("# stub: 0 sounds at=0x00840310 args=obj:word\n# stub_regs: {bad}\n");
            assert!(Vectors::parse(&text).unwrap().stubs().is_err(), "{bad}");
        }
    }

    #[test]
    fn a_host_maths_mark_leaves_the_case_out_and_names_the_instruction() {
        let v = Vectors::parse("# nan: 1 | x87-host-maths:fsin@0x00401234\n0\treturned\t-\t-\t-\n1\treturned\t-\t-\t-\n").unwrap();
        assert!(v.is_evidence(0) && !v.is_evidence(1));
        assert_eq!(v.marks(1), vec![Mark { kind: MarkKind::X87HostMaths(HostMaths::Fsin), at: 0x0040_1234 }]);
        for i in HostMaths::ALL {
            assert_eq!(MarkKind::parse(MarkKind::X87HostMaths(i).name()), Some(MarkKind::X87HostMaths(i)));
        }
        assert_eq!(HostMaths::Fyl2xp1.instruction(), "fyl2xp1");
    }

    #[test]
    fn every_mark_kind_reads_back_by_its_name() {
        use MarkKind::*;
        for k in [X87SignallingLoad, SseTwoNans, X87NanTie, SseNanTie, X87NanPick] {
            assert_eq!(MarkKind::parse(k.name()), Some(k), "{}", k.name());
        }
    }

    #[test]
    fn stub_argument_checks_are_header_lines() {
        let text = "# stub_args: 0 hit checked ret=12 at=0x008cb770\n# stub_args: 1 slot unchecked no function of the image stands at 0x0d200010: the argument count is the spec's word\n0\treturned\t-\t-\t-\n";
        let v = Vectors::parse(text).unwrap();
        let c = v.stub_arg_checks().unwrap();
        assert_eq!((c[0].name.as_str(), c[0].checked_ret, c[0].function), ("hit", Some(12), Some(0x008c_b770)));
        assert_eq!((c[1].index, c[1].checked_ret), (1, None));
        assert!(c[1].reason.starts_with("no function of the image"));
        assert!(Vectors::parse("# stub_args: 0 hit maybe\n").unwrap().stub_arg_checks().is_err());
    }

    #[test]
    fn a_short_row_is_an_error() {
        assert!(Vectors::parse("0\treturned\t-\n").is_err());
        assert!(Vectors::parse("0\tmaybe\t-\t-\t-\n").is_err());
    }
}
