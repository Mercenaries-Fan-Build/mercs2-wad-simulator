//! Checks of a function start against the bytes, for [`crate::reach`]: the refusals of the start rule, and the
//! two lists made from them (`<id>.reach_created_bad.tsv`, `<id>.reach_fragments.tsv`).
//!
//! A start is refused when its own bytes or the code around it show it is not a function entry:
//!
//! | rule | the bytes |
//! |---|---|
//! | `first-byte-int3` | the start's first byte is `cc` (padding) |
//! | `gadget-push-jmp-short` | within 40 bytes before it: `68 <start> eb xx` with the short jump landing on the start (a SecuROM gadget inside a host function) |
//! | `return-address-of-push-jmp` | the 10 bytes before it are `68 <start> e9 rel32`: the start is the return address of `push R; jmp X` |
//! | `pops-below-entry` | (a `jmp`-kind start) its straight-line code pops more than it has pushed before the first branch or return |
//! | `jcc-target-of-other-function` | a conditional jump of another function lands on it, or inside the function's body |
//!
//! A start that is none of those but is `mov dword [var], id; jmp X` (`c7 05 <var> <imm32> e9 <rel32>`, 15 bytes) with
//! `var` and `X` outside the program's own text section is a **SecuROM id stub**: a real code entry, not a game
//! function, reported under the rule `securom-id-stub` apart from the refusals.

use std::collections::BTreeMap;

use iced_x86::{Decoder, DecoderOptions, FlowControl, Instruction, Mnemonic, OpKind};

use crate::reachscan::Scan;

/// The rule that refuses a start and the bytes that show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flaw {
    pub rule: &'static str,
    pub bytes: String,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

/// Every `jcc` target of every decoded function: target to (site, function the site is in).
pub fn conditional_targets<'a>(ops: impl Iterator<Item = (&'a u32, &'a crate::reachscan::Operands)>) -> BTreeMap<u32, Vec<(u32, u32)>> {
    let mut m: BTreeMap<u32, Vec<(u32, u32)>> = BTreeMap::new();
    for (f, o) in ops {
        for (site, t) in &o.conditionals {
            m.entry(*t).or_default().push((*site, *f));
        }
    }
    m
}

/// The function bodies the decoder read: an address inside another function's bytes is a label of it.
pub struct Spans {
    spans: Vec<(u32, u32, u32)>,
    reach_end: Vec<u32>,
}

impl Spans {
    pub fn new<'a>(ops: impl Iterator<Item = (&'a u32, &'a crate::reachscan::Operands)>) -> Spans {
        let mut spans: Vec<(u32, u32, u32)> = ops.flat_map(|(o, ops)| ops.ranges.iter().map(move |r| (r.0, r.1, *o))).collect();
        spans.sort_unstable();
        let mut reach_end = Vec::with_capacity(spans.len());
        let mut m = 0;
        for s in &spans {
            m = m.max(s.1);
            reach_end.push(m);
        }
        Spans { spans, reach_end }
    }

    /// The function whose decoded bytes include `va`, when it is not `va` itself.
    pub fn inside(&self, va: u32) -> Option<u32> {
        let mut i = self.spans.partition_point(|s| s.0 <= va);
        while i > 0 && self.reach_end[i - 1] > va {
            i -= 1;
            let (s, e, o) = self.spans[i];
            if s <= va && va < e && o != va {
                return Some(o);
            }
        }
        None
    }
}

fn bytes_at(sc: &Scan, a: u32, n: usize) -> Vec<u8> {
    sc.code.slice(a, n).map(<[u8]>::to_vec).unwrap_or_default()
}

/// A SecuROM id stub: `mov dword [var], id; jmp X`, with `var` and `X` outside the program's text.
pub fn is_id_stub(sc: &Scan, va: u32) -> bool {
    let b = bytes_at(sc, va, 15);
    if b.len() < 15 || b[0] != 0xc7 || b[1] != 0x05 || b[10] != 0xe9 {
        return false;
    }
    let var = le(&b[2..6]);
    let target = va.wrapping_add(15).wrapping_add(le(&b[11..15]));
    !sc.in_text(var) && sc.code.mapped(var) && sc.code.is_exec(target) && !sc.in_text(target)
}

/// Whether some path of the code at `va` pops below its entry stack depth (a `push` counts 4, a `pop` -4; the
/// paths are followed through direct jumps and both ways of a conditional one, up to 400 instructions).
fn pops_below_entry(sc: &Scan, va: u32) -> bool {
    let mut work: Vec<(u32, i32)> = vec![(va, 0)];
    let mut seen = std::collections::HashSet::new();
    let mut instr = Instruction::default();
    while let Some((mut a, mut depth)) = work.pop() {
        loop {
            if seen.len() > 400 || !seen.insert(a) {
                break;
            }
            let Some(bytes) = sc.code.slice(a, 15) else { break };
            let mut d = Decoder::with_ip(32, bytes, a as u64, DecoderOptions::NONE);
            d.decode_out(&mut instr);
            if instr.is_invalid() {
                break;
            }
            match instr.mnemonic() {
                Mnemonic::Push => depth += 4,
                Mnemonic::Pop => {
                    depth -= 4;
                    if depth < 0 {
                        return true;
                    }
                }
                _ => {}
            }
            let next = a + instr.len() as u32;
            match instr.flow_control() {
                FlowControl::Next => a = next,
                FlowControl::ConditionalBranch if instr.op0_kind() == OpKind::NearBranch32 => {
                    work.push((instr.near_branch_target() as u32, depth));
                    a = next;
                }
                FlowControl::UnconditionalBranch if instr.op0_kind() == OpKind::NearBranch32 && sc.in_text(instr.near_branch_target() as u32) => {
                    a = instr.near_branch_target() as u32;
                }
                _ => break,
            }
        }
    }
    false
}

/// The rule that refuses `va` as a function start (`kind` is the edge kind that reached it, `size` the export body
/// size when it is a function already), or `None`. `cond` is [`conditional_targets`].
pub fn start_flaw(sc: &Scan, va: u32, kind: &str, size: Option<u32>, cond: &BTreeMap<u32, Vec<(u32, u32)>>) -> Option<Flaw> {
    if is_id_stub(sc, va) {
        return Some(Flaw { rule: "securom-id-stub", bytes: hex(&bytes_at(sc, va, 15)) });
    }
    if bytes_at(sc, va, 1).first() == Some(&0xcc) {
        return Some(Flaw { rule: "first-byte-int3", bytes: format!("{} | {}", hex(&bytes_at(sc, va.wrapping_sub(16), 16)), hex(&bytes_at(sc, va, 16))) });
    }
    for p in va.saturating_sub(40)..va {
        let b = bytes_at(sc, p, 7);
        if b.len() == 7 && b[0] == 0x68 && le(&b[1..5]) == va && b[5] == 0xeb && p.wrapping_add(7).wrapping_add(b[6] as i8 as u32) == va {
            return Some(Flaw { rule: "gadget-push-jmp-short", bytes: format!("@0x{p:08x}: {}", hex(&b)) });
        }
    }
    // `push R; jmp X` leaves junk bytes behind the jump before R: look back as far as for a gadget.
    for p in va.saturating_sub(40)..va.saturating_sub(4) {
        let b = bytes_at(sc, p, 10);
        if b.len() == 10 && b[0] == 0x68 && le(&b[1..5]) == va && b[5] == 0xe9 && p + 10 <= va {
            return Some(Flaw { rule: "return-address-of-push-jmp", bytes: format!("@0x{p:08x}: {}", hex(&b)) });
        }
    }
    if kind == "jmp" && pops_below_entry(sc, va) {
        return Some(Flaw { rule: "pops-below-entry", bytes: hex(&bytes_at(sc, va, 24)) });
    }
    let end = va.saturating_add(size.unwrap_or(1).max(1));
    if let Some((t, hits)) = cond.range(va..end).find(|(_, hits)| hits.iter().any(|h| h.1 != va)) {
        let h = hits.iter().find(|h| h.1 != va).copied().unwrap_or((0, 0));
        return Some(Flaw { rule: "jcc-target-of-other-function", bytes: format!("jcc @0x{:08x} in 0x{:08x} lands on 0x{t:08x}: {}", h.0, h.1, hex(&bytes_at(sc, h.0, 6))) });
    }
    None
}

/// The function before `va` ends in `jmp [slot]` (`ff 25 <abs>`, a SecuROM thunk or the end of a stolen prologue)
/// and `va` follows within 16 bytes of its end: what follows is the body the thunk stands for. Returns that function.
pub fn after_slot_jump(sc: &Scan, functions: &BTreeMap<u32, u32>, va: u32) -> Option<u32> {
    let (g, gs) = functions.range(..va).next_back()?;
    let end = g.checked_add(*gs)?;
    (*gs >= 6 && va >= end && va - end <= 16 && bytes_at(sc, end - 6, 2) == [0xff, 0x25]).then_some(*g)
}

/// One analysis-made function that cuts a real one short.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fragment {
    pub va: u32,
    pub size: u32,
    /// The function whose decoded code runs on into `va`, its export size and the end of its decoded code.
    pub cut: u32,
    pub cut_size: u32,
    pub cut_decoded_end: u32,
    /// The function between them: one the cut function jumps to and that jumps to `va` (the moved instruction).
    pub island: Option<u32>,
}

/// Which of `made` (functions of the export that neither the old export nor the create list had) are the
/// continuation of another export function: either its decoded code reaches them past the end of its export
/// body, or they begin where that body ends and are no plausible start (`looks_like_start` false: not
/// 16-aligned after padding, a `ret` or a split).
pub fn fragments(
    made: &[(u32, u32)],
    functions: &BTreeMap<u32, u32>,
    ranges: &BTreeMap<u32, Vec<(u32, u32)>>,
    spans: &Spans,
    jumps: &BTreeMap<u32, Vec<u32>>,
    looks_like_start: &dyn Fn(u32) -> bool,
) -> Vec<Fragment> {
    let mut out = Vec::new();
    for &(va, size) in made {
        let adjacent = functions.range(..va).next_back().filter(|(g, gs)| **g + **gs == va && !looks_like_start(va)).map(|(g, _)| *g);
        let Some(owner) = spans.inside(va).or(adjacent) else { continue };
        let Some(&owner_size) = functions.get(&owner) else { continue };
        if va < owner.saturating_add(owner_size) {
            continue;
        }
        let end = ranges.get(&owner).and_then(|r| r.iter().map(|x| x.1).max()).unwrap_or(0);
        let island = jumps.get(&owner).and_then(|ts| ts.iter().copied().find(|i| *i != va && jumps.get(i).is_some_and(|j| j.contains(&va))));
        out.push(Fragment { va, size, cut: owner, cut_size: owner_size, cut_decoded_end: end, island });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reachscan::{CodeMap, Operands, Sec};

    fn scan(text: Vec<u8>) -> Scan {
        let mut sc = Scan { code: CodeMap { secs: vec![Sec { name: ".text".into(), start: 0x401000, exec: true, bytes: text }] }, ..Default::default() };
        sc.text = (0x401000, 0x401000 + sc.code.secs[0].bytes.len() as u32);
        sc
    }

    fn put(t: &mut [u8], at: usize, b: &[u8]) {
        t[at..at + b.len()].copy_from_slice(b);
    }

    #[test]
    fn a_start_of_padding_is_refused() {
        let mut t = vec![0x90u8; 0x100];
        t[0x40] = 0xcc;
        let f = start_flaw(&scan(t), 0x401040, "data-chain-code", None, &BTreeMap::new()).unwrap();
        assert_eq!(f.rule, "first-byte-int3");
    }

    #[test]
    fn a_gadget_inside_a_host_function_is_refused() {
        // 0x401010: push 0x401019; jmp short 0x401019
        let mut t = vec![0x90u8; 0x100];
        put(&mut t, 0x10, &[0x68, 0x19, 0x10, 0x40, 0x00, 0xeb, 0x00 + 0x02]);
        put(&mut t, 0x17, &[0xcc, 0xcc]);
        assert_eq!(start_flaw(&scan(t.clone()), 0x401019, "call", None, &BTreeMap::new()).unwrap().rule, "gadget-push-jmp-short");
        // A short jump that lands elsewhere is no gadget.
        put(&mut t, 0x15, &[0xeb, 0x08]);
        assert!(start_flaw(&scan(t), 0x401019, "call", None, &BTreeMap::new()).is_none());
    }

    #[test]
    fn the_return_address_of_a_push_jmp_is_refused() {
        // 0x401000: push 0x40100a; jmp 0x401200
        let mut t = vec![0x90u8; 0x300];
        put(&mut t, 0, &[0x68, 0x0a, 0x10, 0x40, 0x00, 0xe9, 0xf6, 0x01, 0x00, 0x00]);
        assert_eq!(start_flaw(&scan(t.clone()), 0x40100a, "takes-address-code", None, &BTreeMap::new()).unwrap().rule, "return-address-of-push-jmp");
        // Junk bytes may sit between the jump and the return address.
        put(&mut t, 0, &[0x68, 0x0e, 0x10, 0x40, 0x00, 0xe9, 0xf6, 0x01, 0x00, 0x00, 0xcb, 0xdb, 0x44, 0x00]);
        t[0x0e] = 0x8b;
        assert_eq!(start_flaw(&scan(t), 0x40100e, "takes-address-code", None, &BTreeMap::new()).unwrap().rule, "return-address-of-push-jmp");
    }

    #[test]
    fn a_jmp_start_that_pops_below_its_entry_is_refused_and_one_that_pushes_first_is_not() {
        let mut t = vec![0x90u8; 0x100];
        put(&mut t, 0x10, &[0x5e, 0x5b, 0xc3]); // pop esi; pop ebx; ret
        put(&mut t, 0x20, &[0x56, 0x5e, 0xc3]); // push esi; pop esi; ret
        let sc = scan(t);
        assert_eq!(start_flaw(&sc, 0x401010, "jmp", None, &BTreeMap::new()).unwrap().rule, "pops-below-entry");
        assert!(start_flaw(&sc, 0x401020, "jmp", None, &BTreeMap::new()).is_none());
        assert!(start_flaw(&sc, 0x401010, "call", None, &BTreeMap::new()).is_none(), "only the jmp kind is tested");
        // The pop may come after a conditional jump.
        let mut t = vec![0x90u8; 0x100];
        put(&mut t, 0x30, &[0x85, 0xc0, 0x74, 0x02, 0x5e, 0xc3, 0xc3]);
        assert_eq!(start_flaw(&scan(t), 0x401030, "jmp", None, &BTreeMap::new()).unwrap().rule, "pops-below-entry");
    }

    #[test]
    fn a_conditional_jump_of_another_function_into_the_body_refuses_it() {
        let sc = scan(vec![0x90u8; 0x100]);
        let cond: BTreeMap<u32, Vec<(u32, u32)>> = [(0x401030, vec![(0x401005, 0x401000)])].into();
        // The body 0x401020..0x401040 holds the target.
        assert_eq!(start_flaw(&sc, 0x401020, "jmp", Some(0x20), &cond).unwrap().rule, "jcc-target-of-other-function");
        // The function's own conditional jump is no evidence against it.
        let own: BTreeMap<u32, Vec<(u32, u32)>> = [(0x401030, vec![(0x401025, 0x401020)])].into();
        assert!(start_flaw(&sc, 0x401020, "jmp", Some(0x20), &own).is_none());
    }

    #[test]
    fn an_id_stub_is_told_from_a_function_by_where_its_variable_and_jump_point() {
        // 0x401000 .text, 0x500000 other section (exec) holds the jump target, 0x600000 the variable.
        let mut t = vec![0x90u8; 0x100];
        let target = 0x500010u32;
        let rel = target.wrapping_sub(0x401000 + 15);
        put(&mut t, 0x20, &[0xc7, 0x05, 0x00, 0x00, 0x60, 0x00, 0x2a, 0x00, 0x00, 0x00, 0xe9]);
        put(&mut t, 0x2b, &rel.to_le_bytes());
        let mut sc = scan(t);
        sc.code.secs.push(Sec { name: "x".into(), start: 0x500000, exec: true, bytes: vec![0xcc; 0x100] });
        sc.code.secs.push(Sec { name: "d".into(), start: 0x600000, exec: false, bytes: vec![0; 0x10] });
        // The jump's target is computed from the end of a 15-byte instruction at 0x401020.
        let rel = target.wrapping_sub(0x401020 + 15);
        put(&mut sc.code.secs[0].bytes, 0x2b, &rel.to_le_bytes());
        assert!(is_id_stub(&sc, 0x401020));
        assert!(!is_id_stub(&sc, 0x401030));
    }

    #[test]
    fn a_function_right_after_a_jmp_through_a_slot_is_the_body_of_the_thunked_function() {
        let mut t = vec![0x90u8; 0x100];
        put(&mut t, 0, &[0xff, 0x25, 0x00, 0x10, 0x50, 0x00]);
        let sc = scan(t);
        let functions: BTreeMap<u32, u32> = [(0x401000, 6), (0x401010, 20), (0x401050, 8)].into();
        assert_eq!(after_slot_jump(&sc, &functions, 0x401010), Some(0x401000));
        assert_eq!(after_slot_jump(&sc, &functions, 0x401050), None, "the function before it does not end in a slot jump");
    }

    #[test]
    fn a_function_the_analysis_made_after_the_end_of_a_decoded_body_is_a_fragment() {
        // Function 0x401000 has the export size 0x10 but its decoded code runs to 0x401040; 0x401030 is a function.
        let ops = Operands { ranges: vec![(0x401000, 0x401040)], ..Default::default() };
        let all: BTreeMap<u32, Operands> = [(0x401000, ops.clone())].into();
        let spans = Spans::new(all.iter());
        let functions: BTreeMap<u32, u32> = [(0x401000, 0x10), (0x401030, 0x8)].into();
        let ranges: BTreeMap<u32, Vec<(u32, u32)>> = [(0x401000, ops.ranges.clone())].into();
        let f = fragments(&[(0x401030, 8), (0x401008, 4)], &functions, &ranges, &spans, &BTreeMap::new(), &|_| true);
        assert_eq!(f, vec![Fragment { va: 0x401030, size: 8, cut: 0x401000, cut_size: 0x10, cut_decoded_end: 0x401040, island: None }]);
        // A function that begins where another's body ends and does not look like a start is its continuation;
        // one that looks like a start is not.
        let functions: BTreeMap<u32, u32> = [(0x401000, 0x16), (0x401016, 0x8)].into();
        let spans = Spans::new(std::iter::empty());
        let ranges = BTreeMap::new();
        assert_eq!(fragments(&[(0x401016, 8)], &functions, &ranges, &spans, &BTreeMap::new(), &|_| false).len(), 1);
        assert!(fragments(&[(0x401016, 8)], &functions, &ranges, &spans, &BTreeMap::new(), &|_| true).is_empty());
        // The island: the cut function jumps to it and it jumps to the fragment.
        let functions: BTreeMap<u32, u32> = [(0x401000, 0x16), (0x401016, 0x8), (0x402000, 0xb)].into();
        let jumps: BTreeMap<u32, Vec<u32>> = [(0x401000, vec![0x402000]), (0x402000, vec![0x401016])].into();
        let f = fragments(&[(0x401016, 8)], &functions, &ranges, &spans, &jumps, &|_| false);
        assert_eq!(f[0].island, Some(0x402000));
    }
}
