//! SecuROM slots for `fn-vectors`: a function of the exe that ends in `jmp [slot]` runs the body the slot leads to.
//!
//! In the exe file a slot holds a stub into SecuROM's VM; in a memory dump of the running game the slot holds the
//! address of the function's plain native body, which sometimes lies in the exe's own code (`0x004FBA90`) and
//! sometimes at an address the file holds other bytes at (`0x024xxxxx`, `0x03330000`). With `slots:` in a spec
//! the machine resolves a slot when the code first reads it:
//!
//! 1. the slot's word in the dump (`--dump <file>` or `dump:`): if it differs from the file's word and the bytes
//!    it points at are native code ([`crate::slots::class`]), that is the body;
//! 2. else the census (`output/_exemap_exports/pc-v10.slot_census.tsv`, `slots: auto` finds it above the spec
//!    or the current directory, `slots: {census: <path>}` names it): a row that gives one native body takes the
//!    body and the dump the census names for it;
//! 3. else the slot stays as the file has it, the case runs into the VM stub, and the row says
//!    `slot 0x… unresolved: <why>`.
//!
//! The body's bytes are read from the dump along the code's own flow (direct jumps, conditional jumps and calls
//! that stay within 128 KiB of the body; calls elsewhere are the exe's own functions) and written into the
//! machine where they differ from the file; the slot's word is written the same way. Both are undone when the
//! spec's services are dropped, and each case's row lists every slot it read, where it led and which dump
//! supplied it.
//!
//! A census row with several different native bodies is not guessed at: without the primary dump holding one of
//! them the slot is unresolved and says so.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};

use iced_x86::{Decoder, DecoderOptions, FlowControl, Instruction, OpKind};
use unicorn_engine::Unicorn;

use crate::fn_libs::{capture, dump_label};
use crate::fn_services::SvcHost;
use crate::slots::{class, Word};

const FLOW_WINDOW: u32 = 0x2_0000;
const MAX_INSNS: usize = 20_000;

/// One slot of the census.
#[derive(Clone, Debug)]
pub struct CensusRow {    /// `(native body address, labels of the dumps that held it)`, one entry per distinct body.
    pub natives: Vec<(u32, Vec<String>)>,
}

/// The census: its rows by slot address and the dumps it names.
pub struct Census {
    pub rows: HashMap<u32, CensusRow>,
    /// `(label, path)`.
    pub dumps: Vec<(String, PathBuf)>,
    pub sha256: String,
}

fn hex(s: &str) -> Option<u32> {
    u32::from_str_radix(s.trim().trim_start_matches("0x").trim_start_matches("0X"), 16).ok()
}

impl Census {
    pub fn read(path: &Path) -> Result<Census, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let root = path.ancestors().nth(3).map(Path::to_path_buf).unwrap_or_default();
        let mut dumps = Vec::new();
        let mut rows = HashMap::new();
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("# dump ") {
                let mut it = rest.splitn(3, ' ');
                let (_, label, p) = (it.next(), it.next(), it.next());
                if let (Some(label), Some(p)) = (label, p) {
                    dumps.push((label.to_string(), root.join(p.trim())));
                }
                continue;
            }
            if line.starts_with('#') || line.starts_with("thunk\t") || line.trim().is_empty() {
                continue;
            }
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() < 5 {
                continue;
            }
            let Some(slot) = hex(f[2]) else { continue };
            let mut natives = Vec::new();
            if let Some(rest) = f[4].strip_prefix("native ") {
                // "native 0xAAAA in l1,l2" (several bodies are separated by "; ")
                for part in rest.split("; ") {
                    let part = part.trim_start_matches("native ");
                    if let Some((a, labels)) = part.split_once(" in ") {
                        if let Some(a) = hex(a) {
                            natives.push((a, labels.split(',').map(str::to_string).collect()));
                        }
                    }
                }
            }
            rows.insert(slot, CensusRow { natives });
        }
        let sha256 = crate::fn_vectors::sha256_of(text.as_bytes());
        Ok(Census { rows, dumps, sha256 })
    }

    /// `output/_exemap_exports/pc-v10.slot_census.tsv` found above `start`.
    pub fn find(start: &Path) -> Option<PathBuf> {
        let start = std::fs::canonicalize(start).ok()?;
        start.ancestors().map(|a| a.join("output/_exemap_exports/pc-v10.slot_census.tsv")).find(|p| p.is_file())
    }
}

/// Where a slot led.
#[derive(Clone, Debug)]
pub struct Resolved {
    pub native: u32,
    pub source: String,
    pub overlay_bytes: usize,
}

/// The slots machinery of one configured machine.
pub struct SlotState {
    pub primary: Option<&'static crate::dump::Capture>,
    pub census: Option<Census>,
    pub resolved: HashMap<u32, Resolved>,
    pub failed: HashMap<u32, String>,
    /// `(address, original bytes)` of everything written, for the machine to put back.
    pub undo: Vec<(u32, Vec<u8>)>,
    /// Pages mapped for bodies that lie outside the image, `(address, length)`, for the machine to unmap.
    pub maps: Vec<(u64, u64)>,
}

impl SlotState {
    pub fn new(primary: Option<&'static crate::dump::Capture>, census: Option<Census>) -> SlotState {
        SlotState { primary, census, resolved: HashMap::new(), failed: HashMap::new(), undo: Vec::new(), maps: Vec::new() }
    }
}

fn decode_at(read: &dyn Fn(u32, usize) -> Option<Vec<u8>>, at: u32) -> Option<Instruction> {
    let bytes = (1..=15usize).rev().find_map(|n| read(at, n))?;
    let mut d = Decoder::with_ip(32, &bytes, at as u64, DecoderOptions::NONE);
    let i = d.decode();
    (!i.is_invalid()).then_some(i)
}

/// The byte ranges `[start, end)` of the code reached from `entry` by the code's own flow.
pub fn body_ranges(read: &dyn Fn(u32, usize) -> Option<Vec<u8>>, entry: u32) -> Vec<(u32, u32)> {
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    let mut queue = VecDeque::from([entry]);
    let lo = entry.saturating_sub(0x1000);
    let hi = entry.saturating_add(FLOW_WINDOW);
    let mut n = 0;
    while let Some(mut at) = queue.pop_front() {
        loop {
            if !seen.insert(at) || n > MAX_INSNS {
                break;
            }
            n += 1;
            let Some(i) = decode_at(read, at) else { break };
            ranges.push((at, at + i.len() as u32));
            let target = || matches!(i.op0_kind(), OpKind::NearBranch32).then(|| i.near_branch32());
            match i.flow_control() {
                FlowControl::Next => {}
                FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch | FlowControl::Call => {
                    if let Some(t) = target().filter(|t| *t >= lo && *t <= hi) {
                        queue.push_back(t);
                    }
                    if i.flow_control() == FlowControl::UnconditionalBranch {
                        break;
                    }
                }
                _ => break,
            }
            at += i.len() as u32;
        }
    }
    ranges.sort();
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for r in ranges {
        match merged.last_mut() {
            Some(m) if r.0 <= m.1 => m.1 = m.1.max(r.1),
            _ => merged.push(r),
        }
    }
    merged
}

/// A slot's first read: resolve it.
pub fn on_read<'a, S: SvcHost>(uc: &mut Unicorn<'a, S>, address: u32, size: usize) {
    if size != 4 || address & 3 != 0 {
        return;
    }
    {
        let Some(a) = uc.get_data_mut().svc().as_mut() else { return };
        let Some(s) = a.slots.as_mut() else { return };
        if let Some(r) = s.resolved.get(&address).cloned() {
            a.note(format!("slot 0x{address:08X} -> 0x{:08X} ({})", r.native, r.source));
            return;
        }
        if let Some(why) = s.failed.get(&address).cloned() {
            a.note(format!("slot 0x{address:08X} unresolved: {why}"));
            return;
        }
    }
    let word_img = uc.mem_read_as_vec(address as u64, 4).ok().map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let Some(word_img) = word_img else { return };
    let outcome = resolve(uc, address, word_img);
    let Some(a) = uc.get_data_mut().svc().as_mut() else { return };
    let Some(s) = a.slots.as_mut() else { return };
    match outcome {
        Ok(Some((r, writes, maps))) => {
            s.undo.extend(writes);
            s.maps.extend(maps);
            s.resolved.insert(address, r.clone());
            a.note(format!("slot 0x{address:08X} -> 0x{:08X} ({}, {} bytes of body differ from the file)", r.native, r.source, r.overlay_bytes));
        }
        Ok(None) => {}
        Err(why) => {
            s.failed.insert(address, why.clone());
            a.note(format!("slot 0x{address:08X} unresolved: {why}"));
        }
    }
}

type Writes = Vec<(u32, Vec<u8>)>;
type Maps = Vec<(u64, u64)>;

/// `Ok(None)`: not a slot (the word is the file's, or a data word); `Err`: a slot that could not be resolved.
fn resolve<'a, S: SvcHost>(uc: &mut Unicorn<'a, S>, slot: u32, word_img: u32) -> Result<Option<(Resolved, Writes, Maps)>, String> {
    let (primary, census_row, dumps) = {
        let a = uc.get_data().svc_ref().as_ref().ok_or("no services")?;
        let s = a.slots.as_ref().ok_or("no slots")?;
        (s.primary, s.census.as_ref().and_then(|c| c.rows.get(&slot).cloned()), s.census.as_ref().map(|c| c.dumps.clone()).unwrap_or_default())
    };
    // 1: the primary dump's word
    let mut why = Vec::new();
    let mut pick: Option<(u32, &'static crate::dump::Capture)> = None;
    if let Some(cap) = primary {
        let mem = cap.mem()?;
        match mem.u32(slot) {
            Ok(w) if w != word_img => match mem.read(w, 16) {
                Ok(code) => match class(w, word_img, Some(&code)) {
                    Word::Native(n) => pick = Some((n, cap)),
                    other => why.push(format!("the dump's word 0x{w:08X} is {other:?}")),
                },
                Err(_) => why.push(format!("the dump's word 0x{w:08X} points at memory the dump did not capture")),
            },
            Ok(_) => why.push("the dump holds the file's word (the slot was never written in that run)".to_string()),
            Err(e) => why.push(format!("the dump: {e}")),
        }
    }
    // 2: the census
    if pick.is_none() {
        match &census_row {
            Some(row) if row.natives.len() == 1 => {
                let (n, labels) = &row.natives[0];
                let (label, path) = labels.iter().find_map(|l| dumps.iter().find(|(dl, _)| dl == l)).ok_or_else(|| format!("the census's dumps for 0x{n:08X} are not listed"))?;
                let cap = capture(path).map_err(|e| format!("census dump {label}: {e}"))?;
                pick = Some((*n, cap));
            }
            Some(row) if row.natives.len() > 1 => why.push(format!("the census lists {} different native bodies", row.natives.len())),
            Some(_) => why.push("the census holds no native body for it".to_string()),
            None => why.push("not in the census".to_string()),
        }
    }
    let Some((native, cap)) = pick else {
        // a slot nobody knows is probably not a slot: only report one the census or the dump knows of
        if census_row.is_some() || primary.is_some_and(|c| c.mem().ok().and_then(|m| m.u32(slot).ok()).is_some_and(|w| w != word_img)) {
            return Err(why.join("; "));
        }
        return Ok(None);
    };
    let mem = cap.mem()?;
    let read = |va: u32, n: usize| mem.read(va, n).ok();
    let ranges = body_ranges(&read, native);
    if ranges.is_empty() {
        return Err(format!("no code at 0x{native:08X} in {}", dump_label(&cap.path)));
    }
    let mut writes: Writes = Vec::new();
    let mut maps: Maps = Vec::new();
    let mut differ = 0usize;
    for (b, e) in ranges {
        let Some(dump_bytes) = read(b, (e - b) as usize) else { continue };
        let cur = uc.mem_read_as_vec(b as u64, (e - b) as usize).ok();
        if cur.as_deref() != Some(&dump_bytes[..]) {
            if let Some(cur) = cur {
                writes.push((b, cur));
            } else {
                // not mapped in the machine: the body lives outside the image; map it
                let page = b as u64 & !0xFFF;
                let end = ((e as u64) + 0xFFF) & !0xFFF;
                uc.mem_map(page, end - page, unicorn_engine::Prot::ALL).map_err(|e| format!("map the body at 0x{b:08X}: {e:?}"))?;
                maps.push((page, end - page));
            }
            uc.mem_write(b as u64, &dump_bytes).map_err(|e| format!("write the body at 0x{b:08X}: {e:?}"))?;
            differ += dump_bytes.len();
        }
    }
    writes.push((slot, word_img.to_le_bytes().to_vec()));
    uc.mem_write(slot as u64, &native.to_le_bytes()).map_err(|e| format!("write the slot: {e:?}"))?;
    Ok(Some((Resolved { native, source: format!("dump {}", dump_label(&cap.path)), overlay_bytes: differ }, writes, maps)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_census_row_gives_its_bodies_and_dumps() {
        let dir = std::env::temp_dir().join("fn_slots_census_test").join("a").join("b").join("c");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("census.tsv");
        std::fs::write(
            &p,
            "# slot-census x\n# dump 0 mid game-files/x/mid.dmp\n\nthunk\tname\tslot\tinit\tcensus\thead\tprologue\tmid\n0x00401000\tt\t0x0245E52C\t0x024E9BE0\tnative 0x004FBA90 in mid\tplain\t0\tnative\n0x00401010\tt\t0x0245E530\t0x024E9BE0\tstub everywhere\t-\t0\tinit\n",
        )
        .unwrap();
        let c = Census::read(&p).unwrap();
        assert_eq!(c.rows[&0x0245E52C].natives, vec![(0x004F_BA90, vec!["mid".to_string()])]);
        assert!(c.rows[&0x0245E530].natives.is_empty());
        assert_eq!(c.dumps.len(), 1);
    }

    #[test]
    fn a_body_is_the_code_its_own_flow_reaches() {
        // 0x1000: cmp eax,0; je 0x1008; ret ; 0x1008: call 0x1010 ; ret ; 0x1010: ret ; far: call 0x900000
        let code: Vec<u8> = vec![0x83, 0xF8, 0x00, 0x74, 0x03, 0xC3, 0x90, 0x90, 0xE8, 0x03, 0x00, 0x00, 0x00, 0xC3, 0x90, 0x90, 0xC3];
        let read = |va: u32, n: usize| {
            let o = va.checked_sub(0x1000)? as usize;
            code.get(o..o + n).map(|s| s.to_vec())
        };
        let r = body_ranges(&read, 0x1000);
        assert_eq!(r, vec![(0x1000, 0x1006), (0x1008, 0x100E), (0x1010, 0x1011)]);
    }
}
