//! The function-pointer tables of one image: `exemap slots`, the input of `slot` evidence.
//!
//! The data objects are the ones [`crate::reachscan::DataIndex`] defines for the reach walk: a data address
//! that code names (an operand) or that an aligned data dword holds starts an object, and the object runs to
//! the next named address, the end of its section or the object cap. No second extent rule exists.
//!
//! A **table** is an object with at least one dword that is a function start of the image's export. A **chain
//! object** is an object with at least one dword that is the start of a table or of another chain object (a
//! static object holding a table pointer, a table of tables), found by repeating until nothing is added. For
//! each, the dwords are listed from the object's start up to its last function or object pointer: a function
//! pointer ([`Slot::Fn`]), a pointer to a table or chain object ([`Slot::Obj`]), anything else [`Slot::Empty`]
//! (a pointer to a string, a constant, zero). A table that is an RTTI vtable is marked, because `vtable`
//! evidence already covers it.
//!
//! `<id>.slots.tsv` has the header `table\toffset\tkind\tvalue` and one row per listed dword: `kind` is `fn` or
//! `obj` with the pointer in `value` (hex), or `rtti` (offset 0, value 0) once per RTTI vtable. The slot count
//! of a table is the offset of its last row divided by 4, plus one.

use std::collections::{BTreeMap, BTreeSet};

use crate::reachscan::Scan;
use crate::Error;

/// One dword of a table or chain object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// Neither a function start nor a table: not evidence of anything.
    Empty,
    /// A function start of the export.
    Fn(u32),
    /// The start of a table or chain object.
    Obj(u32),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Table {
    /// An RTTI vtable (`exemap rtti`): paired by `vtable` evidence, not by `slot`.
    pub rtti: bool,
    /// The dwords from the start through the last function or object pointer.
    pub slots: Vec<Slot>,
}

#[derive(Clone, Debug, Default)]
pub struct Inventory {
    pub tables: BTreeMap<u32, Table>,
}

/// Every table and chain object of the image `scan` read. `starts` are the export's function starts and `rtti`
/// the addresses of its RTTI vtables. `scan.data.declared` are the reviewed function tables
/// ([`crate::functiontables`]): each is one object whose every non-null entry is a function, a function of the export or not.
pub fn inventory(scan: &Scan, starts: &BTreeSet<u32>, rtti: &BTreeSet<u32>) -> Inventory {
    // Every object with at least one function or object pointer, before the chain closure.
    let mut found: BTreeMap<u32, Vec<Slot>> = BTreeMap::new();
    let declared_starts: BTreeSet<u32> = scan.data.declared.iter().map(|d| d.0).collect();
    for &t in scan.data.named.iter().chain(&declared_starts) {
        if t % 4 != 0 || scan.data.declared.iter().any(|d| d.0 < t && t < d.1) {
            continue;
        }
        let in_declared = declared_starts.contains(&t);
        let Some((_, end)) = scan.data.extent(&scan.code, t) else { continue };
        let mut slots = Vec::new();
        let mut a = t;
        while a + 4 <= end {
            let Some(v) = scan.code.u32_at(a) else { break };
            slots.push(if starts.contains(&v) || (in_declared && v != 0 && scan.code.is_exec(v)) {
                Slot::Fn(v)
            } else if v != t && v % 4 == 0 && scan.data.named.contains(&v) {
                Slot::Obj(v)
            } else {
                Slot::Empty
            });
            a += 4;
        }
        while slots.last() == Some(&Slot::Empty) {
            slots.pop();
        }
        if !slots.is_empty() {
            found.insert(t, slots);
        }
    }
    let mut live: BTreeSet<u32> = found.iter().filter(|(_, s)| s.iter().any(|x| matches!(x, Slot::Fn(_)))).map(|(t, _)| *t).collect();
    loop {
        let more: Vec<u32> = found.iter().filter(|(t, s)| !live.contains(t) && s.iter().any(|x| matches!(x, Slot::Obj(o) if live.contains(o)))).map(|(t, _)| *t).collect();
        if more.is_empty() {
            break;
        }
        live.extend(more);
    }
    let mut tables = BTreeMap::new();
    for t in &live {
        let mut slots: Vec<Slot> = found[t].iter().map(|s| match s {
            Slot::Obj(o) if !live.contains(o) => Slot::Empty,
            s => *s,
        }).collect();
        while slots.last() == Some(&Slot::Empty) {
            slots.pop();
        }
        tables.insert(*t, Table { rtti: rtti.contains(t), slots });
    }
    Inventory { tables }
}

pub const HEADER: &str = "table\toffset\tkind\tvalue";

pub fn to_tsv(inv: &Inventory) -> String {
    let mut out = format!("{HEADER}\n");
    for (t, table) in &inv.tables {
        if table.rtti {
            out.push_str(&format!("0x{t:08x}\t0\trtti\t0x00000000\n"));
        }
        for (i, s) in table.slots.iter().enumerate() {
            match s {
                Slot::Empty => {}
                Slot::Fn(f) => out.push_str(&format!("0x{t:08x}\t{}\tfn\t0x{f:08x}\n", i * 4)),
                Slot::Obj(o) => out.push_str(&format!("0x{t:08x}\t{}\tobj\t0x{o:08x}\n", i * 4)),
            }
        }
    }
    out
}

pub fn parse_tsv(text: &str, file: &str) -> Result<Inventory, Error> {
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        return Err(Error::new(format!("{file}: header is not {HEADER:?}")));
    }
    let hex = |s: &str, what: &str, n: usize| {
        s.strip_prefix("0x").and_then(|h| u32::from_str_radix(h, 16).ok()).ok_or_else(|| Error::new(format!("{file} line {n}: {what} {s:?} is not 0x<hex>")))
    };
    let mut tables: BTreeMap<u32, Table> = BTreeMap::new();
    for (i, l) in lines.enumerate() {
        let n = i + 2;
        let f: Vec<&str> = l.split('\t').collect();
        let [t, off, kind, value] = f[..] else {
            return Err(Error::new(format!("{file} line {n}: {} fields, expected 4", f.len())));
        };
        let table = tables.entry(hex(t, "table", n)?).or_default();
        let off: usize = off.parse().map_err(|e| Error::new(format!("{file} line {n}: offset {off:?}: {e}")))?;
        if !off.is_multiple_of(4) {
            return Err(Error::new(format!("{file} line {n}: offset {off} is not a multiple of 4")));
        }
        let slot = match kind {
            "rtti" => {
                table.rtti = true;
                continue;
            }
            "fn" => Slot::Fn(hex(value, "value", n)?),
            "obj" => Slot::Obj(hex(value, "value", n)?),
            other => return Err(Error::new(format!("{file} line {n}: kind {other:?} is none of fn, obj, rtti"))),
        };
        if table.slots.len() > off / 4 {
            return Err(Error::new(format!("{file} line {n}: offset {off} is out of order or repeated")));
        }
        table.slots.resize(off / 4, Slot::Empty);
        table.slots.push(slot);
    }
    Ok(Inventory { tables })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reachscan::{CodeMap, Sec};

    fn image(data: &[u32]) -> CodeMap {
        let mut bytes = Vec::new();
        for d in data {
            bytes.extend_from_slice(&d.to_le_bytes());
        }
        CodeMap {
            secs: vec![
                Sec { name: ".text".into(), start: 0x401000, exec: true, bytes: vec![0xcc; 0x100] },
                Sec { name: ".rdata".into(), start: 0x402000, exec: false, bytes },
            ],
        }
    }

    fn scan(code: CodeMap, named: &[u32], starts: &BTreeSet<u32>) -> Scan {
        let data = crate::reachscan::DataIndex::build(&code, named.iter().copied(), std::iter::empty(), 0x1000);
        Scan { code, data, starts: starts.clone(), ..Default::default() }
    }

    #[test]
    fn a_table_runs_to_the_next_named_address_and_lists_its_function_pointers() {
        // 0x402000: {f1, f2, 0, f1}; 0x402010: {f2} (named, so the first object ends before it).
        let starts: BTreeSet<u32> = [0x401010, 0x401020].into();
        let code = image(&[0x401010, 0x401020, 0, 0x401010, 0x401020]);
        let s = scan(code, &[0x402000, 0x402010], &starts);
        let inv = inventory(&s, &starts, &BTreeSet::new());
        assert_eq!(inv.tables[&0x402000].slots, vec![Slot::Fn(0x401010), Slot::Fn(0x401020), Slot::Empty, Slot::Fn(0x401010)]);
        assert_eq!(inv.tables[&0x402010].slots, vec![Slot::Fn(0x401020)]);
    }

    #[test]
    fn a_declared_table_is_one_object_whatever_inside_it_is_named_and_lists_every_non_null_entry() {
        // 0x402000..0x402010 is declared: {f1, 0x401030 (no function of the export), 0, f2}. Something names 0x402008.
        let starts: BTreeSet<u32> = [0x401010, 0x401020].into();
        let code = image(&[0x401010, 0x401030, 0, 0x401020, 0x401010]);
        let mut s = scan(code, &[0x402000, 0x402008, 0x402010], &starts);
        s.data.declared = vec![(0x402000, 0x402010)];
        let inv = inventory(&s, &starts, &BTreeSet::new());
        assert_eq!(inv.tables[&0x402000].slots, vec![Slot::Fn(0x401010), Slot::Fn(0x401030), Slot::Empty, Slot::Fn(0x401020)]);
        assert!(!inv.tables.contains_key(&0x402008), "an address inside the declared table is no object of its own");
    }

    #[test]
    fn a_chain_object_is_a_table_of_tables_and_a_pointer_to_a_plain_object_is_empty() {
        // 0x402000 holds {0x402010 (a table), 0x402020 (a string)}; 0x402010 holds {f1}.
        let starts: BTreeSet<u32> = [0x401010].into();
        let code = image(&[0x402010, 0x402020, 0, 0, 0x401010, 0, 0, 0, 0x6f6f66, 0]);
        let s = scan(code, &[0x402000, 0x402010, 0x402020], &starts);
        let inv = inventory(&s, &starts, &BTreeSet::new());
        assert_eq!(inv.tables[&0x402000].slots, vec![Slot::Obj(0x402010)]);
        assert!(!inv.tables.contains_key(&0x402020));
    }

    #[test]
    fn rtti_vtables_are_marked_and_the_tsv_round_trips() {
        let starts: BTreeSet<u32> = [0x401010, 0x401020].into();
        let code = image(&[0x401010, 0, 0x401020, 0, 0x402000]);
        let s = scan(code, &[0x402000, 0x402010], &starts);
        let rtti: BTreeSet<u32> = [0x402000].into();
        let inv = inventory(&s, &starts, &rtti);
        assert!(inv.tables[&0x402000].rtti);
        let text = to_tsv(&inv);
        let back = parse_tsv(&text, "t").unwrap();
        assert_eq!(back.tables, inv.tables);
        assert!(parse_tsv("table\toffset\tkind\tvalue\n0x402000\t3\tfn\t0x401010\n", "t").is_err(), "an offset that is no multiple of 4");
    }
}
