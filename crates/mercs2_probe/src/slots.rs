//! `slot-census` and `dump-disasm`: the SecuROM slots of pc-v10 read once for the whole exe, and the code
//! behind a slot read out of a memory dump.
//!
//! A SecuROM split leaves a thunk `jmp [slot]` (`FF 25 <slot>`) in the game's code. The slot's word in the
//! image is a stub; at run time SecuROM writes there either another stub (its VM) or the address of the
//! function's native body, which the game then jumps to directly. Which one a slot holds is only seen in a
//! dump of the running game, and not every dump holds the same: a slot is written when its function is
//! first called.
//!
//! `slot-census` reads every `jmp [slot]` thunk of the image's Ghidra functions export (a thunk whose
//! first bytes are not `FF 25` is a direct forwarder and is counted, not listed) and the slot's word in
//! every dump given. It also takes every other `.text` function whose body is a short frame setup
//! (at most four `push`/`mov esp,ebp`/`and esp,imm`/`sub esp,imm` instructions) followed by
//! `jmp [slot]` with the slot in `0x024xxxxx` (SecuROM's slot range in pc-v10): its `prologue` column is
//! the setup's byte count, and its native body runs in the same frame. A bare thunk has prologue 0.
//! Each dump's word is classed:
//! * `init`: the image's own word, and a stub (the slot was never written in that run);
//! * `vm`: a stub entering SecuROM's VM (`68 imm32` three times, then `9C`, as the `ws-slots1` check);
//! * `stub`: a first-call stub (`68 imm32; E8 rel32`);
//! * `native`: anything else: a body the game runs;
//! * `unread`: the dump did not capture the slot or the bytes behind its word.
//!
//! A thunk's census is `native <addr> in <dumps>` (one entry per distinct body), else `stub everywhere`
//! when every dump read the slot, else `unread in <n> dumps`. Every dump must open as a verified v1.0
//! capture ([`crate::dump::Capture::open`]); one that does not fails the census.
//!
//! `dump-disasm` disassembles from given addresses in a dump the way `handoff/parity/ws-trail2/follow_dump.py`
//! does: it follows `jmp [slot]` through the dump, folds `push next; jmp X` and `push R; push X; ret` into
//! calls of X that return to the pushed address (and goes on there), follows plain jumps and queues the
//! targets of conditional jumps, and names the functions of the Ghidra export it reaches.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use iced_x86::{Decoder, DecoderOptions, Formatter, Instruction, IntelFormatter, Mnemonic, OpKind, Register};

use crate::dump::{Capture, Mem};

/// One function of the export: what these commands read.
#[derive(serde::Deserialize)]
struct Record {
    kind: String,
    va: Option<String>,
    name: Option<String>,
    thunk: Option<bool>,
    thunk_target: Option<String>,
    block: Option<String>,
}

fn hex(s: &str) -> Result<u32, String> {
    u32::from_str_radix(s.trim_start_matches("0x").trim_start_matches("0X"), 16).map_err(|e| format!("{s:?} is not a hex address: {e}"))
}

/// One function of the export.
struct Function {
    va: u32,
    name: String,
    thunk: bool,
    /// The thunk's target when it is an address.
    target: Option<u32>,
    /// The memory block Ghidra put it in (`.text` is the game's code).
    block: String,
}

/// The export's functions.
fn read_export(path: &Path) -> Result<Vec<Function>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = Vec::new();
    let mut ended = false;
    for (i, line) in text.lines().enumerate() {
        let r: Record = serde_json::from_str(line).map_err(|e| format!("{} line {}: {e}", path.display(), i + 1))?;
        match r.kind.as_str() {
            "function" => {
                let va = hex(r.va.as_deref().ok_or_else(|| format!("{} line {}: a function with no va", path.display(), i + 1))?)?;
                let target = r.thunk_target.as_deref().filter(|t| t.starts_with("0x")).map(hex).transpose()?;
                out.push(Function { va, name: r.name.unwrap_or_default(), thunk: r.thunk.unwrap_or(false), target, block: r.block.unwrap_or_default() });
            }
            "end" => ended = true,
            _ => {}
        }
    }
    if !ended {
        return Err(format!("{}: no end record; the export is truncated", path.display()));
    }
    Ok(out)
}

/// The image file mapped at its base: (base, bytes by virtual address offset).
struct Image {
    base: u32,
    mapped: Vec<u8>,
}

impl Image {
    fn open(path: &Path) -> Result<Image, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let pe = mercs2_exemap::image::Image::parse(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        let base = pe.pe.image_base;
        let end = pe.pe.sections.iter().map(|s| s.vaddr + s.vsize.max(s.raw_size)).max().ok_or("the image has no sections")?;
        let mapped = pe.mapped(0..end).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Image { base, mapped })
    }

    fn read(&self, va: u32, len: usize) -> Option<&[u8]> {
        let off = va.checked_sub(self.base)? as usize;
        self.mapped.get(off..off + len)
    }

    /// Up to `max` bytes from `va` (fewer at the end of the image).
    fn code_at(&self, va: u32, max: usize) -> Option<&[u8]> {
        let off = va.checked_sub(self.base)? as usize;
        self.mapped.get(off..).map(|s| &s[..s.len().min(max)])
    }

    fn u32(&self, va: u32) -> Option<u32> {
        self.read(va, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

/// What a dump's slot word is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Word {
    Init,
    Vm(u32),
    Stub(u32),
    Native(u32),
    Unread,
}

/// Class the word `value` of a slot whose image word is `init`, with the bytes behind it.
/// The image's own word is `init` only when its bytes are a stub: an image word can point at a native body
/// (pc-v10's slot `0x245DFAC` holds `0x030A0000`, code in every dump).
pub fn class(value: u32, init: u32, code: Option<&[u8]>) -> Word {
    let Some(c) = code else { return Word::Unread };
    let vm = c.len() >= 16 && c[0] == 0x68 && c[5] == 0x68 && c[10] == 0x68 && c[15] == 0x9C;
    let stub = c.len() >= 6 && c[0] == 0x68 && c[5] == 0xE8;
    match (vm || stub, value == init) {
        (true, true) => Word::Init,
        (true, false) if vm => Word::Vm(value),
        (true, false) => Word::Stub(value),
        (false, _) => Word::Native(value),
    }
}

/// What a native body's first bytes are, from the census of every native body of pc-v10 (36 dumps, 2026-12-17):
/// * `gated`: `dec dword [counter]; jz <far>` first (`FF 0D`, `55 FF 0D`, or `8D 05 … FF 88`/`2D … FF 08`), then
///   game code: the body runs natively and enters SecuROM only when the counter reaches zero;
/// * `idiom`: `push`/`mov eax, imm; push` first: an obfuscated call (`push R; jmp X`, `push R; push X; ret`), often
///   the stack probe of a large frame;
/// * `masked`: `pushfd` first: an obfuscated load (`mov r,[a]; xor r,[b]; mov r,[r]; popfd`);
/// * `import`: `jmp [iat]`;
/// * `plain`: anything else (a prologue: `sub esp`, `push ebp; mov ebp, esp`, `push ebx`…).
pub fn head_shape(c: &[u8]) -> &'static str {
    let at = |i: usize| c.get(i).copied();
    let jz_far = |i: usize| at(i) == Some(0x0F) && at(i + 1) == Some(0x84);
    if (at(0) == Some(0xFF) && at(1) == Some(0x0D) && jz_far(6))
        || (at(0) == Some(0x55) && at(1) == Some(0xFF) && at(2) == Some(0x0D) && jz_far(7))
        || (at(0) == Some(0x8D) && at(1) == Some(0x05) && (jz_far(12) || jz_far(13)))
    {
        "gated"
    } else if at(0) == Some(0x68) || (at(0) == Some(0xB8) && at(5) == Some(0x68)) {
        "idiom"
    } else if at(0) == Some(0x9C) {
        "masked"
    } else if at(0) == Some(0xFF) && at(1) == Some(0x25) {
        "import"
    } else {
        "plain"
    }
}

/// A dump's label: its run (scene and date) and file name for a rig snapshot, else its file name.
fn label(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    let stem = path.file_stem().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = stem.split_once('_').map(|(d, l)| if d.chars().all(|c| c.is_ascii_digit()) { l.to_string() } else { stem.clone() }).unwrap_or(stem.clone());
    match s.split_once("/runs/") {
        Some((_, rest)) => {
            let run = rest.split("/original/").next().unwrap_or(rest);
            format!("{run}/{stem}")
        }
        None => stem,
    }
}

/// The slot range the census takes behind a prologue: SecuROM's split slots in pc-v10 (`0x0245A460`,
/// `0x02455B38`, `0x0245DFAC` …). The `0x02A30000` VM dispatcher sits outside it.
pub const PROLOGUE_SLOT_RANGE: std::ops::Range<u32> = 0x0240_0000..0x0250_0000;

/// The most frame-setup instructions a prologue may have before its `jmp [slot]`.
pub const MAX_PROLOGUE_INSTRUCTIONS: usize = 4;

/// Whether `ins` only sets up a frame: `push reg|imm`, `mov esp/ebp, reg`, `and esp, imm`, `sub esp, imm`.
fn is_frame_setup(ins: &Instruction) -> bool {
    let imm = |k: OpKind| matches!(k, OpKind::Immediate8 | OpKind::Immediate8to32 | OpKind::Immediate32);
    match ins.mnemonic() {
        Mnemonic::Push => matches!(ins.op0_kind(), OpKind::Register) || imm(ins.op0_kind()),
        Mnemonic::Mov => ins.op0_kind() == OpKind::Register && ins.op1_kind() == OpKind::Register && matches!(ins.op0_register(), Register::ESP | Register::EBP),
        Mnemonic::And | Mnemonic::Sub => ins.op0_kind() == OpKind::Register && ins.op0_register() == Register::ESP && imm(ins.op1_kind()),
        _ => false,
    }
}

/// A function whose code is at most [`MAX_PROLOGUE_INSTRUCTIONS`] frame-setup instructions and then
/// `jmp [slot]` with the slot in [`PROLOGUE_SLOT_RANGE`]: the setup's byte count and the slot. `ip` is the
/// function's address; `code` the bytes at it (fewer than the setup needs means no match).
pub fn prologue_jump(code: &[u8], ip: u32) -> Option<(usize, u32)> {
    let mut dec = Decoder::with_ip(32, code, u64::from(ip), DecoderOptions::NONE);
    let mut ins = Instruction::default();
    let mut prologue = 0usize;
    for _ in 0..=MAX_PROLOGUE_INSTRUCTIONS {
        if !dec.can_decode() {
            return None;
        }
        dec.decode_out(&mut ins);
        if ins.is_invalid() {
            return None;
        }
        if ins.mnemonic() == Mnemonic::Jmp {
            if ins.op0_kind() != OpKind::Memory || ins.memory_base() != Register::None || ins.memory_index() != Register::None {
                return None;
            }
            let slot = ins.memory_displacement32();
            return PROLOGUE_SLOT_RANGE.contains(&slot).then_some((prologue, slot));
        }
        if !is_frame_setup(&ins) {
            return None;
        }
        prologue += ins.len();
    }
    None
}

/// One row of the census.
pub struct Row {
    pub thunk: u32,
    pub name: String,
    pub slot: u32,
    pub init: u32,
    /// Bytes of frame setup before the `jmp [slot]` (0 for a bare thunk): the body runs in that frame.
    pub prologue: usize,
    pub words: Vec<Word>,
}

/// The census of a row over the dumps' labels.
pub fn verdict(words: &[Word], labels: &[String]) -> String {
    let mut native: BTreeMap<u32, Vec<&str>> = BTreeMap::new();
    for (w, l) in words.iter().zip(labels) {
        if let Word::Native(a) = w {
            native.entry(*a).or_default().push(l);
        }
    }
    if !native.is_empty() {
        return native.iter().map(|(a, ls)| format!("native 0x{a:08X} in {}", ls.join(","))).collect::<Vec<_>>().join("; ");
    }
    let unread = words.iter().filter(|w| **w == Word::Unread).count();
    if unread == 0 {
        "stub everywhere".into()
    } else {
        format!("unread in {unread} dumps")
    }
}

fn word_text(w: &Word) -> String {
    match w {
        Word::Init => "init".into(),
        Word::Vm(a) => format!("vm 0x{a:08X}"),
        Word::Stub(a) => format!("stub 0x{a:08X}"),
        Word::Native(a) => format!("native 0x{a:08X}"),
        Word::Unread => "unread".into(),
    }
}

fn mem_read(mem: &Mem, va: u32, len: usize) -> Option<Vec<u8>> {
    mem.read(va, len).ok()
}

/// `slot-census --functions <jsonl> --image <exe> --out <tsv> <dump>...`
pub fn census_cli(args: &[String]) -> Result<(), String> {
    let mut functions = None;
    let mut image = None;
    let mut out = None;
    let mut dumps = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--functions" => functions = it.next().map(PathBuf::from),
            "--image" => image = it.next().map(PathBuf::from),
            "--out" => out = it.next().map(PathBuf::from),
            s if s.starts_with("--") => return Err(format!("unknown flag {s}")),
            s => dumps.push(PathBuf::from(s)),
        }
    }
    let usage = "usage: mercs2_probe slot-census --functions <pc-v10.functions.jsonl> --image <mercs2_unpacked.exe> --out <tsv> <dump.dmp>...";
    let (Some(functions), Some(image), Some(out)) = (functions, image, out) else { return Err(usage.into()) };
    if dumps.is_empty() {
        return Err(format!("no dump given; {usage}"));
    }
    let fns = read_export(&functions)?;
    let img = Image::open(&image)?;
    let mut rows = Vec::new();
    let (mut direct, mut thunks, mut securom, mut bare, mut prologues) = (0usize, 0usize, 0usize, 0usize, 0usize);
    for Function { va, name, thunk, target, block } in &fns {
        // A thunk in SecuROM's own sections (`Stext`, `.securom`) jumps between SecuROM's parts (the VM
        // dispatcher `0x2A30000` behind `0x1AAFF10`): not a split of game code.
        if *thunk && target.is_some() && block != ".text" {
            securom += 1;
            continue;
        }
        if block != ".text" {
            continue;
        }
        let is_thunk = *thunk && target.is_some();
        if is_thunk {
            thunks += 1;
        }
        let code = img.code_at(*va, 32).ok_or_else(|| format!("function 0x{va:08X} is outside the image"))?;
        let (prologue, slot) = if is_thunk && code.len() >= 6 && code[0] == 0xFF && code[1] == 0x25 {
            bare += 1;
            (0, u32::from_le_bytes([code[2], code[3], code[4], code[5]]))
        } else if let Some((len, slot)) = prologue_jump(code, *va) {
            prologues += 1;
            (len, slot)
        } else {
            if is_thunk {
                direct += 1;
            }
            continue;
        };
        let init = img.u32(slot).ok_or_else(|| format!("function 0x{va:08X}: slot 0x{slot:08X} is outside the image"))?;
        rows.push(Row { thunk: *va, name: name.clone(), slot, init, prologue, words: Vec::new() });
    }
    let mut labels = Vec::new();
    // The first bytes of each native body, from the first dump that holds it (the `head` column).
    let mut heads: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
    for d in &dumps {
        let cap = Capture::open(d)?;
        let mem = cap.mem()?;
        labels.push(label(d));
        for r in rows.iter_mut() {
            let w = match mem.u32(r.slot) {
                Err(_) => Word::Unread,
                Ok(v) => {
                    let code = mem_read(&mem, v, 16);
                    let w = class(v, r.init, code.as_deref());
                    if let (Word::Native(a), Some(c)) = (&w, code) {
                        heads.entry(*a).or_insert(c);
                    }
                    w
                }
            };
            r.words.push(w);
        }
        eprintln!("[slot-census] {} read ({})", labels.last().expect("pushed"), cap.build_id);
    }
    let mut s = String::new();
    let _ = writeln!(s, "# slot-census image={} functions={} dumps={}", image.display(), functions.display(), dumps.len());
    for (i, (l, d)) in labels.iter().zip(&dumps).enumerate() {
        let _ = writeln!(s, "# dump {i} {l} {}", d.display());
    }
    let _ = writeln!(s, "thunk\tname\tslot\tinit\tcensus\thead\tprologue\t{}", labels.join("\t"));
    let mut native_rows = 0;
    for r in &rows {
        let v = verdict(&r.words, &labels);
        if v.starts_with("native") {
            native_rows += 1;
        }
        let words: Vec<String> = r.words.iter().map(word_text).collect();
        let head = r
            .words
            .iter()
            .find_map(|w| if let Word::Native(a) = w { heads.get(a) } else { None })
            .map(|c| format!("{} {}", head_shape(c), c.iter().map(|b| format!("{b:02x}")).collect::<String>()))
            .unwrap_or_else(|| "-".into());
        let _ = writeln!(s, "0x{:08X}\t{}\t0x{:08X}\t0x{:08X}\t{v}\t{head}\t{}\t{}", r.thunk, r.name, r.slot, r.init, r.prologue, words.join("\t"));
    }
    std::fs::write(&out, s).map_err(|e| format!("{}: {e}", out.display()))?;
    println!(
        "thunks     {thunks} with an address target: {securom} in SecuROM's sections (not listed); {bare} bare jmp [slot], {prologues} prologue-then-jmp [slot] (the prologue column), {direct} direct forwarders"
    );
    let mut shapes: BTreeMap<&str, usize> = BTreeMap::new();
    for r in &rows {
        let head = r.words.iter().find_map(|w| if let Word::Native(a) = w { heads.get(a) } else { None });
        if let Some(h) = head {
            *shapes.entry(head_shape(h)).or_default() += 1;
        }
    }
    println!("native     by first bytes: {}", shapes.iter().map(|(k, n)| format!("{k} {n}")).collect::<Vec<_>>().join(", "));
    println!("census     {native_rows} with a native body in some dump, {} without", rows.len() - native_rows);
    println!("out        -> {}", out.display());
    Ok(())
}

/// The listing `dump-disasm` prints for `starts` (at most `max_blocks` blocks, `max_bytes` per block).
pub fn disasm(read: &dyn Fn(u32, usize) -> Option<Vec<u8>>, names: &HashMap<u32, String>, starts: &[u32], max_blocks: usize, max_bytes: usize) -> String {
    let mut out = String::new();
    let mut seen = BTreeSet::new();
    let mut todo: std::collections::VecDeque<u32> = starts.iter().copied().collect();
    let mut blocks = 0;
    let mut fmt = IntelFormatter::new();
    fmt.options_mut().set_hex_prefix("0x");
    fmt.options_mut().set_hex_suffix("");
    fmt.options_mut().set_uppercase_hex(false);
    fmt.options_mut().set_space_after_operand_separator(false);
    let in_image = |a: u32| (0x0040_0000..0x0320_0000).contains(&a);
    let named = |a: u32| names.get(&a).map(|n| format!(" <{n}>")).unwrap_or_default();
    while let Some(va) = todo.pop_front() {
        if !seen.insert(va) {
            continue;
        }
        if blocks == max_blocks {
            let _ = writeln!(out, "-- stopped: {max_blocks} blocks listed, {} more queued", todo.len() + 1);
            break;
        }
        blocks += 1;
        let _ = writeln!(out, "-- block 0x{va:08x}{}", named(va));
        let Some(bytes) = read(va, max_bytes).or_else(|| (1..max_bytes).rev().find_map(|n| read(va, n))) else {
            let _ = writeln!(out, "     (not captured)");
            continue;
        };
        let mut dec = Decoder::with_ip(32, &bytes, u64::from(va), DecoderOptions::NONE);
        let mut pushes: Vec<u32> = Vec::new();
        let mut last_push: Option<u32> = None;
        let mut ended = false;
        let mut ins = Instruction::default();
        while dec.can_decode() {
            dec.decode_out(&mut ins);
            let at = ins.ip() as u32;
            let mut text = String::new();
            fmt.format(&ins, &mut text);
            if ins.is_invalid() {
                let _ = writeln!(out, "  {at:x}: (bad)");
                ended = true;
                break;
            }
            let target = match ins.op0_kind() {
                OpKind::NearBranch32 | OpKind::NearBranch16 => Some(ins.near_branch_target() as u32),
                _ => None,
            };
            let _ = writeln!(out, "  {at:x}: {text}{}", target.map(named).unwrap_or_default());
            match ins.mnemonic() {
                Mnemonic::Ret | Mnemonic::Retf => {
                    if let [.., r, x] = pushes[..] {
                        if r != 0 && x != 0 && in_image(x) {
                            let _ = writeln!(out, "     (call 0x{x:x}{}, returns to 0x{r:x})", named(x));
                            todo.push_front(r);
                        }
                    }
                    ended = true;
                    break;
                }
                Mnemonic::Int3 => {
                    ended = true;
                    break;
                }
                Mnemonic::Jmp => {
                    if let Some(t) = target {
                        match last_push {
                            Some(r) => {
                                let _ = writeln!(out, "     (call 0x{t:x}{}, returns to 0x{r:x})", named(t));
                                todo.push_front(r);
                            }
                            None => todo.push_front(t),
                        }
                    } else if ins.op0_kind() == OpKind::Memory && ins.memory_base() == Register::None && ins.memory_index() == Register::None {
                        let slot = ins.memory_displacement32();
                        match read(slot, 4) {
                            Some(w) => {
                                let t = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
                                let _ = writeln!(out, "     -> 0x{t:x}{}", named(t));
                                todo.push_front(t);
                            }
                            None => {
                                let _ = writeln!(out, "     -> slot 0x{slot:x} not captured");
                            }
                        }
                    } else {
                        let _ = writeln!(out, "     (computed jump: not followed)");
                    }
                    ended = true;
                    break;
                }
                _ => {}
            }
            if ins.mnemonic() == Mnemonic::Push {
                let imm = match ins.op0_kind() {
                    OpKind::Immediate32 | OpKind::Immediate8to32 => Some(ins.immediate32()),
                    _ => None,
                };
                pushes.push(imm.unwrap_or(0));
                last_push = imm.filter(|&a| in_image(a));
            } else {
                last_push = None;
            }
            if ins.flow_control() == iced_x86::FlowControl::ConditionalBranch {
                if let Some(t) = target {
                    todo.push_back(t);
                }
            }
        }
        if !ended {
            let _ = writeln!(out, "     (block not ended within {} bytes)", bytes.len());
        }
    }
    out
}

/// `dump-disasm <dump> <0xVA>... [--functions <jsonl>] [--blocks N] [--bytes N]`
pub fn disasm_cli(args: &[String]) -> Result<(), String> {
    let mut functions = None;
    let mut max_blocks = 60usize;
    let mut max_bytes = 4096usize;
    let mut pos = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--functions" => functions = it.next().map(PathBuf::from),
            "--blocks" => max_blocks = it.next().ok_or("--blocks needs a number")?.parse().map_err(|e| format!("--blocks: {e}"))?,
            "--bytes" => max_bytes = it.next().ok_or("--bytes needs a number")?.parse().map_err(|e| format!("--bytes: {e}"))?,
            s if s.starts_with("--") => return Err(format!("unknown flag {s}")),
            s => pos.push(s.to_string()),
        }
    }
    let usage = "usage: mercs2_probe dump-disasm <dump.dmp> <0xVA>... [--functions <pc-v10.functions.jsonl>] [--blocks N] [--bytes N]";
    if pos.len() < 2 {
        return Err(usage.into());
    }
    let starts: Vec<u32> = pos[1..].iter().map(|s| hex(s)).collect::<Result<_, _>>()?;
    let names: HashMap<u32, String> = match &functions {
        Some(f) => read_export(f)?.into_iter().map(|f| (f.va, f.name)).collect(),
        None => HashMap::new(),
    };
    let cap = Capture::open(Path::new(&pos[0]))?;
    let mem = cap.mem()?;
    println!("[dump-disasm] {} (build {})", cap.path.display(), cap.build_id);
    let read = |va: u32, n: usize| mem.read(va, n).ok();
    print!("{}", disasm(&read, &names, &starts, max_blocks, max_bytes));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_class_by_their_bytes() {
        let vm = [0x68, 1, 2, 3, 4, 0x68, 1, 2, 3, 4, 0x68, 1, 2, 3, 4, 0x9C];
        assert_eq!(class(0x10, 0x10, Some(&vm)), Word::Init);
        assert_eq!(class(0x030A_0000, 0x030A_0000, Some(&[0x83, 0xec, 0x28, 0x53, 0x55, 0x56])), Word::Native(0x030A_0000));
        assert_eq!(class(0x10, 0x10, None), Word::Unread);
        assert_eq!(class(0x20, 0x10, Some(&vm)), Word::Vm(0x20));
        assert_eq!(class(0x20, 0x10, Some(&[0x68, 0x7a, 0x11, 0x4f, 0x02, 0xe8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])), Word::Stub(0x20));
        assert_eq!(class(0x20, 0x10, Some(&[0x83, 0xec, 0x4c, 0x53, 0x55, 0x56, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])), Word::Native(0x20));
        assert_eq!(class(0x20, 0x10, None), Word::Unread);
    }

    /// pc-v10 `0x5873E0`: `push ebp; mov ebp,esp; and esp,0xfffffff8; jmp [0x02455B38]`. The body runs in
    /// the frame the prologue made, so the census records its 6 bytes and reads the slot's word.
    #[test]
    fn prologue_then_slot_jump() {
        let case = [0x55, 0x8b, 0xec, 0x83, 0xe4, 0xf8, 0xff, 0x25, 0x38, 0x5b, 0x45, 0x02];
        assert_eq!(prologue_jump(&case, 0x0058_73E0), Some((6, 0x0245_5B38)));
        // A bare thunk is a prologue of 0 bytes.
        assert_eq!(prologue_jump(&[0xFF, 0x25, 0x38, 0x5B, 0x45, 0x02], 0x0055_BFD0), Some((0, 0x0245_5B38)));
        // A call is not frame setup.
        assert_eq!(prologue_jump(&[0x55, 0xE8, 0, 0, 0, 0, 0xFF, 0x25, 0x38, 0x5B, 0x45, 0x02], 0x0058_73E0), None);
        // A slot outside 0x024xxxxx is not a SecuROM split (the VM dispatcher's 0x02A30000 is outside it too).
        assert_eq!(prologue_jump(&[0x55, 0xFF, 0x25, 0x00, 0x00, 0x40, 0x00], 0x0058_73E0), None);
        assert_eq!(prologue_jump(&[0x55, 0xFF, 0x25, 0x00, 0x00, 0x2A, 0x02], 0x0058_73E0), None);
        // Five frame-setup instructions are more than a short prologue.
        assert_eq!(prologue_jump(&[0x53, 0x56, 0x57, 0x55, 0x51, 0xFF, 0x25, 0x38, 0x5B, 0x45, 0x02], 0x0058_73E0), None);
        // Code that is cut short before the jump is no match.
        assert_eq!(prologue_jump(&[0x55, 0x8B], 0x0058_73E0), None);
    }

    #[test]
    fn head_shapes() {
        let h = |s: &str| (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect::<Vec<u8>>();
        assert_eq!(head_shape(&h("ff0dfb404f020f848abe10008b0785c0")), "gated");
        assert_eq!(head_shape(&h("55ff0df7474f020f841643")), "gated");
        assert_eq!(head_shape(&h("8d05febd4e02ff88f88400000f84a368")), "gated");
        assert_eq!(head_shape(&h("8d05f1954f022d0c580000ff080f8413")), "gated");
        assert_eq!(head_shape(&h("b80020010068b03648026850e89e00c3")), "idiom");
        assert_eq!(head_shape(&h("9c8b0dccad4502330d01da6c008b099d")), "masked");
        assert_eq!(head_shape(&h("83ec40568bb09c030000")), "plain");
    }

    #[test]
    fn verdicts() {
        let l: Vec<String> = ["mm", "fw", "ng"].map(String::from).to_vec();
        assert_eq!(verdict(&[Word::Native(0x247FE50), Word::Native(0x247FE50), Word::Vm(0x24E9310)], &l), "native 0x0247FE50 in mm,fw");
        assert_eq!(verdict(&[Word::Init, Word::Vm(1), Word::Stub(2)], &l), "stub everywhere");
        assert_eq!(verdict(&[Word::Init, Word::Unread, Word::Stub(2)], &l), "unread in 1 dumps");
    }

    #[test]
    fn labels_name_rig_runs_and_files() {
        assert_eq!(label(Path::new("/x/game-files/memory-dumps/updated-chris-exports/20261021_chris-jacobs-flying-winch.dmp")), "chris-jacobs-flying-winch");
        assert_eq!(label(Path::new("/x/harness-scratch/retail-oracle/runs/clock/dump_probe/1213_012612/original/memory/20261213_at-3000ms.dmp")), "clock/dump_probe/1213_012612/at-3000ms");
    }

    /// `push R; jmp X` and `push R; push X; ret` are calls of X returning to R; `jmp [slot]` follows the slot.
    #[test]
    fn disasm_folds_call_idioms_and_follows_slots() {
        let mut mem: HashMap<u32, u8> = HashMap::new();
        let mut put = |at: u32, bytes: &[u8]| {
            for (i, b) in bytes.iter().enumerate() {
                mem.insert(at + i as u32, *b);
            }
        };
        // 0x500000: push 0x500010; jmp 0x600000
        put(0x50_0000, &[0x68, 0x10, 0x00, 0x50, 0x00, 0xE9, 0xF6, 0xFF, 0x0F, 0x00]);
        // 0x500010: push 0x500020; push 0x600000; ret
        put(0x50_0010, &[0x68, 0x20, 0x00, 0x50, 0x00, 0x68, 0x00, 0x00, 0x60, 0x00, 0xC3]);
        // 0x500020: jmp [0x700000]
        put(0x50_0020, &[0xFF, 0x25, 0x00, 0x00, 0x70, 0x00]);
        put(0x70_0000, &[0x30, 0x00, 0x50, 0x00]);
        // 0x500030: ret
        put(0x50_0030, &[0xC3]);
        let read = |va: u32, n: usize| (0..n as u32).map(|i| mem.get(&(va + i)).copied()).collect::<Option<Vec<u8>>>();
        let names: HashMap<u32, String> = [(0x60_0000, "FUN_00600000".to_string())].into();
        let text = disasm(&read, &names, &[0x50_0000], 10, 16);
        let blocks: Vec<&str> = text.lines().filter(|l| l.starts_with("-- block")).collect();
        assert_eq!(blocks, ["-- block 0x00500000", "-- block 0x00500010", "-- block 0x00500020", "-- block 0x00500030"], "{text}");
        assert!(text.contains("(call 0x600000 <FUN_00600000>, returns to 0x500010)"), "{text}");
        assert!(text.contains("(call 0x600000 <FUN_00600000>, returns to 0x500020)"), "{text}");
        assert!(text.contains("-> 0x500030"), "{text}");
    }
}
