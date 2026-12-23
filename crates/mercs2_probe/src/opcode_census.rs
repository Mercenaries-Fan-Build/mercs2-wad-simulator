//! `opcode-census`: which functions of an exe contain the instructions `fn-vectors` cannot give a processor's answer
//! for, by the reach walk's function list.
//!
//! ```text
//! mercs2_probe opcode-census <exe> <image.reach.tsv> <out.tsv>
//! ```
//!
//! The instructions are the ten x87 ones the emulator computes in host floating point
//! ([`crate::fn_services::host_maths`]) and, counted apart, `rcpss`/`rcpps`/`rsqrtss`/`rsqrtps`, which it computes as
//! exact quotients where a processor approximates.
//!
//! Each function start of the table is decoded from the image's own bytes, twice. **Flow**: from the start along
//! fall-through, branches and jumps (not calls), through `[index*4 + table]` jump tables, never into another start of
//! the table. **Sweep**: every byte from the start to the next start, one instruction after another; it also reads code
//! no jump was followed to, and data as code. A function is counted by flow; `sweep_only` lists what only the sweep saw.
//!
//! The output has one line per table function that either decoding found something in:
//! `va name class system sites mnemonics sweep_only library_calls`, a mnemonic as `name:count@address+address`.
//! `library_calls` lists the `d3dx9` and `msvcr80` imports the function calls (directly or through a `jmp [slot]`
//! thunk); such a function has a line even with no counted instruction of its own, since a library may run one for it.

use std::collections::{BTreeMap, BTreeSet};

use iced_x86::{Decoder, DecoderOptions, FlowControl, Instruction, Mnemonic, OpKind, Register};

use crate::fn_emu::MappedImage;

/// One function start of a reach table.
pub(crate) struct Start {
    pub va: u32,
    pub name: String,
    pub class: String,
    pub system: String,
}

/// What a function's code contains: instruction address -> name, by flow and by the linear sweep, and the import
/// slots it calls (by flow).
#[derive(Default)]
pub(crate) struct Found {
    pub flow: BTreeMap<u32, &'static str>,
    pub sweep: BTreeMap<u32, &'static str>,
    pub slots: BTreeSet<u32>,
}

/// The slot a call or jump reaches: `[slot]` itself, or a near target that is a `jmp [slot]` thunk.
fn called_slot(read: &dyn Fn(u32, usize) -> Option<Vec<u8>>, insn: &Instruction) -> Option<u32> {
    let absolute = |i: &Instruction| (i.op0_kind() == OpKind::Memory && i.memory_base() == Register::None && i.memory_index() == Register::None).then(|| i.memory_displacement32());
    if insn.op0_kind() == OpKind::NearBranch32 {
        let thunk = decode(read, insn.near_branch32())?;
        return (thunk.flow_control() == FlowControl::IndirectBranch).then(|| absolute(&thunk))?;
    }
    absolute(insn)
}

const LIMIT: usize = 100_000;
/// The longest stretch the sweep reads for one function (the last start of a section has no next one near).
const SWEEP_LIMIT: u32 = 0x1_0000;

fn counted(m: Mnemonic) -> Option<&'static str> {
    Some(match m {
        Mnemonic::Rcpss => "rcpss",
        Mnemonic::Rcpps => "rcpps",
        Mnemonic::Rsqrtss => "rsqrtss",
        Mnemonic::Rsqrtps => "rsqrtps",
        m => crate::fn_services::host_maths(m)?.instruction(),
    })
}

fn decode(read: &dyn Fn(u32, usize) -> Option<Vec<u8>>, at: u32) -> Option<Instruction> {
    let mut bytes = (1..=15).rev().find_map(|n| read(at, n))?;
    let have = bytes.len();
    bytes.resize(15, 0);
    let insn = Decoder::with_ip(32, &bytes, at as u64, DecoderOptions::NONE).decode();
    (!insn.is_invalid() && insn.len() <= have).then_some(insn)
}

/// Decode the function at `va`; `starts` are all the table's addresses, `va` among them.
pub(crate) fn scan(read: &dyn Fn(u32, usize) -> Option<Vec<u8>>, va: u32, starts: &BTreeSet<u32>) -> Found {
    let mut found = Found::default();
    let next = starts.range(va.saturating_add(1)..).next().copied().unwrap_or(u32::MAX).min(va.saturating_add(SWEEP_LIMIT));
    let other = |a: u32| a != va && starts.contains(&a);
    let mut seen = BTreeSet::new();
    let mut work = vec![va];
    while let Some(mut at) = work.pop() {
        while !other(at) && seen.len() < LIMIT && seen.insert(at) {
            let Some(insn) = decode(read, at) else { break };
            if let Some(name) = counted(insn.mnemonic()) {
                found.flow.insert(at, name);
            }
            let after = at.wrapping_add(insn.len() as u32);
            let target = (insn.op0_kind() == OpKind::NearBranch32).then(|| insn.near_branch32());
            if matches!(insn.flow_control(), FlowControl::Call | FlowControl::IndirectCall | FlowControl::UnconditionalBranch | FlowControl::IndirectBranch) {
                found.slots.extend(called_slot(read, &insn));
            }
            match insn.flow_control() {
                FlowControl::Next | FlowControl::Call | FlowControl::IndirectCall => at = after,
                FlowControl::ConditionalBranch => {
                    work.extend(target);
                    at = after;
                }
                FlowControl::UnconditionalBranch => match target {
                    Some(t) => at = t,
                    None => break,
                },
                FlowControl::IndirectBranch => {
                    // a switch: `jmp [index*4 + table]`, its entries inside this function
                    if insn.op0_kind() == OpKind::Memory && insn.memory_base() == Register::None && insn.memory_index_scale() == 4 {
                        let table = insn.memory_displacement32();
                        for i in 0..1024u32 {
                            let Some(e) = read(table.wrapping_add(4 * i), 4) else { break };
                            let e = u32::from_le_bytes([e[0], e[1], e[2], e[3]]);
                            if e < va || e >= next {
                                break;
                            }
                            work.push(e);
                        }
                    }
                    break;
                }
                _ => break,
            }
        }
    }
    let mut at = va;
    while at < next && read(at, 1).is_some() {
        match decode(read, at) {
            Some(insn) => {
                if let Some(name) = counted(insn.mnemonic()) {
                    found.sweep.insert(at, name);
                }
                at += insn.len() as u32;
            }
            None => at += 1,
        }
    }
    found
}

/// The function rows of a reach table, and every address it lists (a row with no function still ends the one before).
pub(crate) fn parse_table(text: &str) -> Result<(Vec<Start>, BTreeSet<u32>), String> {
    let mut lines = text.lines();
    let head: Vec<&str> = lines.next().ok_or("empty reach table")?.split('\t').collect();
    let column = |name: &str| head.iter().position(|h| *h == name).ok_or_else(|| format!("the reach table has no column {name:?}"));
    let (va, name, class, system) = (column("va")?, column("name")?, column("class")?, column("system")?);
    let mut out = Vec::new();
    let mut all = BTreeSet::new();
    for (i, line) in lines.enumerate() {
        let c: Vec<&str> = line.split('\t').collect();
        if c.len() != head.len() {
            return Err(format!("reach table line {}: {} cells, want {}", i + 2, c.len(), head.len()));
        }
        let at = c[va].strip_prefix("0x").and_then(|h| u32::from_str_radix(h, 16).ok()).ok_or_else(|| format!("reach table line {}: va {:?}", i + 2, c[va]))?;
        all.insert(at);
        if c[name] != "(no function in the export)" {
            out.push(Start { va: at, name: c[name].to_string(), class: c[class].to_string(), system: c[system].to_string() });
        }
    }
    Ok((out, all))
}

fn names(sites: &BTreeMap<u32, &'static str>) -> String {
    let mut count: BTreeMap<&str, usize> = BTreeMap::new();
    for n in sites.values() {
        *count.entry(n).or_default() += 1;
    }
    let at = |n: &str| sites.iter().filter(|(_, m)| **m == n).map(|(a, _)| format!("{a:x}")).collect::<Vec<_>>().join("+");
    count.iter().map(|(n, c)| format!("{n}:{c}@{}", at(n))).collect::<Vec<_>>().join(",")
}

/// `opcode-census <exe> <reach.tsv> <out.tsv>`.
pub fn run(args: &[String]) -> Result<(), String> {
    let [image, table, out] = args else { return Err("usage: mercs2_probe opcode-census <exe> <image.reach.tsv> <out.tsv>".into()) };
    let read_file = |p: &str| std::fs::read(p).map_err(|e| format!("read {p}: {e}"));
    let image = MappedImage::pe(&read_file(image)?)?;
    let (starts, all) = parse_table(&String::from_utf8(read_file(table)?).map_err(|e| format!("{table}: {e}"))?)?;
    let read = |a: u32, n: usize| image.bytes(a, n);
    // the maths the exe does in its libraries is not in its own bytes: list who calls them
    let libraries: BTreeMap<u32, &str> = image.slots.iter().filter(|(_, n)| ["d3dx9", "msvcr80"].iter().any(|d| n.to_ascii_lowercase().starts_with(d))).map(|(a, n)| (*a, n.as_str())).collect();
    let mut text = String::from("va\tname\tclass\tsystem\tsites\tmnemonics\tsweep_only\tlibrary_calls\n");
    let mut unreadable = 0;
    let mut rows = 0;
    for s in &starts {
        if read(s.va, 1).is_none() {
            unreadable += 1;
            continue;
        }
        let f = scan(&read, s.va, &all);
        let only: BTreeMap<u32, &'static str> = f.sweep.iter().filter(|(a, _)| !f.flow.contains_key(a)).map(|(a, n)| (*a, *n)).collect();
        let calls: Vec<&str> = f.slots.iter().filter_map(|a| libraries.get(a).copied()).collect();
        if f.flow.is_empty() && only.is_empty() && calls.is_empty() {
            continue;
        }
        rows += usize::from(!f.flow.is_empty() || !only.is_empty());
        text.push_str(&format!("0x{:08x}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n", s.va, s.name, s.class, s.system, f.flow.len(), names(&f.flow), names(&only), calls.join(",")));
    }
    std::fs::write(out, text).map_err(|e| format!("write {out}: {e}"))?;
    eprintln!("[opcode-census] functions in the table {}, start not in the image {unreadable}, with a counted instruction {rows}", starts.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 0x1000: fsin; jz +3 (over ret) ; ret ; pad ; fcos ; jmp [eax*4+0x1020]. The table holds 0x1018: fpatan; ret.
    /// 0x1030, another function: rsqrtss xmm0,xmm0; ret. 0x1010: an fptan only the sweep sees.
    fn image() -> Vec<u8> {
        let mut b = vec![0xCCu8; 0x40];
        let mut put = |at: usize, code: &[u8]| b[at..at + code.len()].copy_from_slice(code);
        put(0x00, &[0xD9, 0xFE, 0x74, 0x01, 0xC3, 0xD9, 0xFF, 0xFF, 0x24, 0x85, 0x20, 0x10, 0x00, 0x00]);
        put(0x10, &[0xD9, 0xF2, 0xC3]);
        put(0x18, &[0xD9, 0xF3, 0xC3]);
        put(0x20, &[0x18, 0x10, 0, 0]);
        put(0x30, &[0xF3, 0x0F, 0x52, 0xC0, 0xC3]);
        b
    }

    fn scan_at(va: u32) -> (Vec<&'static str>, Vec<&'static str>) {
        let code = image();
        let read = |a: u32, n: usize| code.get(a.checked_sub(0x1000)? as usize..)?.get(..n).map(<[u8]>::to_vec);
        let f = scan(&read, va, &BTreeSet::from([0x1000, 0x1030]));
        (f.flow.values().copied().collect(), f.sweep.values().copied().collect())
    }

    #[test]
    fn a_function_is_followed_through_its_branches_and_jump_table_and_not_into_the_next() {
        let (flow, sweep) = scan_at(0x1000);
        assert_eq!(flow, ["fsin", "fcos", "fpatan"]);
        assert_eq!(sweep, ["fsin", "fcos", "fptan", "fpatan"], "the sweep also reads what nothing jumps to");
        assert_eq!(scan_at(0x1030).0, ["rsqrtss"]);
    }

    #[test]
    fn the_import_slots_a_function_calls_are_listed_directly_and_through_a_thunk() {
        // call [0x2000]; call 0x100c (a `jmp [0x2004]` thunk); ret
        let code = [0xFF, 0x15, 0x00, 0x20, 0, 0, 0xE8, 0x01, 0, 0, 0, 0xC3, 0xFF, 0x25, 0x04, 0x20, 0, 0];
        let read = |a: u32, n: usize| code.get(a.checked_sub(0x1000)? as usize..)?.get(..n).map(<[u8]>::to_vec);
        let f = scan(&read, 0x1000, &BTreeSet::from([0x1000]));
        assert_eq!(f.slots, BTreeSet::from([0x2000, 0x2004]));
    }

    #[test]
    fn a_reach_table_is_read_by_its_column_names() {
        let t = "va\tname\tclass\tsystem\n0x00401000\tf\treached\trender\n0x00401010\t(no function in the export)\treached\trender\n";
        let (starts, all) = parse_table(t).unwrap();
        assert_eq!((starts.len(), starts[0].va, starts[0].system.as_str(), all.len()), (1, 0x0040_1000, "render", 2));
        assert!(parse_table("va\tname\n").is_err());
    }
}
