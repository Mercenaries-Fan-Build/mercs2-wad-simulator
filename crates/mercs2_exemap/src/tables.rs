//! Name tables: data records that hold a name inline and function pointers at fixed offsets after it,
//! the same on every platform (the AI action table: `HeliIdle` at pc-v10 `0x00D1AA98` with its `+0x20`
//! action at name `+0x18`, `0x00548FC0`; x360-retail `0x82B7ADA8`, `0x822AF0E0`).
//!
//! `exemap tables` scans the non-executable sections of an image for every 4-byte-aligned identifier of 4 to
//! 24 characters (`[A-Za-z_][A-Za-z0-9_]*`, then NUL) and, at every 4-byte offset from the end of the
//! name up to [`REACH`], the word (in the image's byte order) that is a function start of the image's Ghidra
//! export. Each such word is one row: the record's name address, the name, the offset, the function. The
//! matcher's `table` evidence pairs two images' functions found under the same name at the same offset,
//! when that (name, offset) holds exactly one function in each image ([`crate::matcher`]).

use std::collections::HashSet;

use crate::Error;

/// How far after the start of the name a function pointer is looked for.
pub const REACH: u32 = 0x40;
pub const HEADER: &str = "record\tname\toffset\tfunction";

/// One function pointer found after a name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableEntry {
    pub record: u32,
    pub name: String,
    pub offset: u32,
    pub function: u32,
}

/// The identifier that starts at `b[0]`, if one does (NUL-terminated, 4 to 24 characters).
fn ident(b: &[u8]) -> Option<&str> {
    let first = *b.first()?;
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return None;
    }
    let n = b.iter().take(25).position(|&c| c == 0)?;
    if !(4..=24).contains(&n) || !b[..n].iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_') {
        return None;
    }
    std::str::from_utf8(&b[..n]).ok()
}

/// Scan one section's bytes mapped at `va`; `big_endian` for the console images. A word at an address of
/// `vtable_slots` (the image's rtti vtables) is a vtable's slot, not a record's field: it is never read.
pub fn scan(bytes: &[u8], va: u32, big_endian: bool, functions: &HashSet<u32>, vtable_slots: &HashSet<u32>) -> Vec<TableEntry> {
    let word = |o: usize| -> Option<u32> {
        let w: [u8; 4] = bytes.get(o..o + 4)?.try_into().ok()?;
        Some(if big_endian { u32::from_be_bytes(w) } else { u32::from_le_bytes(w) })
    };
    let mut names: Vec<(usize, &str)> = Vec::new();
    let mut p = 0usize;
    while p + 4 <= bytes.len() {
        if let Some(name) = ident(&bytes[p..]) {
            names.push((p, name));
            p += (name.len() + 1).div_ceil(4) * 4;
        } else {
            p += 4;
        }
    }
    let at: HashSet<usize> = names.iter().map(|n| n.0).collect();
    let mut out = Vec::new();
    for (i, &(p, name)) in names.iter().enumerate() {
        if stride(&names, i, &at).is_none() {
            continue;
        }
        let start = (name.len() + 1).div_ceil(4) * 4;
        let found: Vec<(usize, u32)> =
            (start..=REACH as usize)
                .step_by(4)
                .filter(|k| !vtable_slots.contains(&(va + (p + k) as u32)))
                .filter_map(|k| word(p + k).filter(|f| functions.contains(f)).map(|f| (k, f)))
                .collect();
        // The name is a field of the record: zeros from its end to the first function pointer (a string of a
        // packed pool is followed by the next string, not by its record's fields).
        let Some(&(first, _)) = found.first() else { continue };
        if bytes[p + name.len()..p + first].iter().any(|&b| b != 0) {
            continue;
        }
        // Three function pointers in a row are a vtable after a string (pc-v10 "Error" at 0x00BA8B24, a class
        // with no rtti), not the fields of a named record.
        let ks: HashSet<usize> = found.iter().map(|f| f.0).collect();
        if ks.iter().any(|k| ks.contains(&(k + 4)) && ks.contains(&(k + 8))) {
            continue;
        }
        for (k, f) in found {
            out.push(TableEntry { record: va + p as u32, name: name.to_string(), offset: k as u32, function: f });
        }
    }
    out
}

/// The record stride of the name at `names[i]`: the smallest `S` (at most [`MAX_STRIDE`]) such that the name
/// is one of three names at a constant distance `S` (`p, p+S, p+2S`, `p-S, p, p+S` or `p-2S, p-S, p`): one of
/// three or more records of a table. A name in no such run (a string beside a vtable, a message) is not a
/// table record.
fn stride(names: &[(usize, &str)], i: usize, at: &HashSet<usize>) -> Option<usize> {
    let p = names[i].0;
    let has = |q: Option<usize>| q.is_some_and(|q| at.contains(&q));
    let after = names[i + 1..].iter().map(|n| n.0 - p).take_while(|&s| s <= MAX_STRIDE);
    let before = names[..i].iter().rev().map(|n| p - n.0).take_while(|&s| s <= MAX_STRIDE);
    after.chain(before).filter(|&s| {
        let (up, up2, down, down2) = (Some(p + s), Some(p + 2 * s), p.checked_sub(s), p.checked_sub(2 * s));
        (has(up) && (has(up2) || has(down))) || (has(down) && has(down2))
    }).min()
}

/// The largest record a table's stride may span.
pub const MAX_STRIDE: usize = 0x1000;

pub fn to_tsv(image_id: &str, rows: &[TableEntry]) -> String {
    let mut s = format!("# tables image={image_id}\n{HEADER}\n");
    for r in rows {
        s.push_str(&format!("0x{:08x}\t{}\t0x{:x}\t0x{:08x}\n", r.record, r.name, r.offset, r.function));
    }
    s
}

pub fn parse_tsv(text: &str, what: &str) -> Result<Vec<TableEntry>, Error> {
    let mut lines = text.lines().filter(|l| !l.starts_with('#'));
    if lines.next() != Some(HEADER) {
        return Err(Error::new(format!("{what}: the header is not {HEADER:?}")));
    }
    let hex = |s: &str, n: usize| u32::from_str_radix(s.trim_start_matches("0x"), 16).map_err(|e| Error::new(format!("{what} row {n}: {s:?}: {e}")));
    lines
        .enumerate()
        .map(|(n, l)| {
            let c: Vec<&str> = l.split('\t').collect();
            let [record, name, offset, function] = c[..] else {
                return Err(Error::new(format!("{what} row {}: {} cells, not 4", n + 1, c.len())));
            };
            Ok(TableEntry { record: hex(record, n + 1)?, name: name.to_string(), offset: hex(offset, n + 1)?, function: hex(function, n + 1)? })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_action_record_in_either_byte_order() {
        // pc-v10 0x00D1AA90: 3.0f, "HeliIdle", 0x548FC0 at name +0x18, 0x548F70 at +0x20; two more records
        // of the table at a stride of 0x40.
        let record = |name: &[u8], f: [u32; 2], be: bool| {
            let mut r = name.to_vec();
            r.resize(0x18, 0);
            for w in f {
                r.extend_from_slice(&if be { w.to_be_bytes() } else { w.to_le_bytes() });
                r.extend_from_slice(&[0; 4]);
            }
            r.resize(0x40, 0);
            r
        };
        let table = |be: bool, f: [u32; 2]| {
            let mut t = vec![0, 0, 0, 0, 0, 0, 0x40, 0x40];
            t.extend(record(b"HeliIdle", f, be));
            t.extend(record(b"HeliMove", [0, 0], be));
            t.extend(record(b"HeliAttack", [0, 0], be));
            t
        };
        let pc = table(false, [0x548FC0, 0x548F70]);
        let fns: HashSet<u32> = [0x548FC0, 0x548F70].into();
        let none = HashSet::new();
        let got = scan(&pc, 0x00D1AA90, false, &fns, &none);
        assert_eq!(
            got,
            vec![
                TableEntry { record: 0x00D1AA98, name: "HeliIdle".into(), offset: 0x18, function: 0x548FC0 },
                TableEntry { record: 0x00D1AA98, name: "HeliIdle".into(), offset: 0x20, function: 0x548F70 },
            ]
        );
        let x = table(true, [0x822AF0E0, 0x822AF068]);
        let got = scan(&x, 0x82B7ADA0, true, &[0x822AF0E0, 0x822AF068].into(), &none);
        assert_eq!(got.iter().map(|e| (e.offset, e.function)).collect::<Vec<_>>(), vec![(0x18, 0x822AF0E0), (0x20, 0x822AF068)]);
        assert_eq!(parse_tsv(&to_tsv("pc-v10", &got), "t").unwrap().len(), 2);
        // One record alone is no table.
        let mut lone = vec![0u8; 8];
        lone.extend(record(b"HeliIdle", [0x548FC0, 0x548F70], false));
        assert!(scan(&lone, 0, false, &fns, &none).is_empty());
        // A name followed by three function pointers in a row (a vtable without rtti) is no record.
        let mut vt = table(false, [0x548FC0, 0x548F70]);
        vt[8 + 0x1C..8 + 0x20].copy_from_slice(&0x548F00u32.to_le_bytes());
        let fns3: HashSet<u32> = [0x548FC0, 0x548F70, 0x548F00].into();
        assert!(scan(&vt, 0x00D1AA90, false, &fns3, &none).is_empty());
        // A name followed by a vtable (its slots in rtti) is no record: its first pointer is a slot.
        assert!(scan(&pc, 0x00D1AA90, false, &fns, &[0x00D1AA98 + 0x18].into()).is_empty());
    }

    #[test]
    fn table_evidence_pairs_a_name_and_offset_with_one_function_on_each_side() {
        use crate::matcher::{match_images, Evidence, Exports};
        let e = |n: &str, k: u32, f: u32| TableEntry { record: 0, name: n.into(), offset: k, function: f };
        let a = Exports { tables: vec![e("HeliIdle", 0x18, 1), e("HeliIdle", 0x20, 4), e("Dup", 0x18, 2), e("Dup", 0x18, 3)], ..Default::default() };
        let b = Exports { tables: vec![e("HeliIdle", 0x18, 11), e("HeliIdle", 0x1C, 14), e("Dup", 0x18, 12)], ..Default::default() };
        let o = match_images(&a, &b, false, &[Evidence::Table].into(), &[]).unwrap();
        assert_eq!(o.pairs.iter().map(|p| (p.a, p.b)).collect::<Vec<_>>(), vec![(1, 11)]);
        // A function under two names (a shared stub) pairs under neither.
        let a2 = Exports { tables: vec![e("HeliIdle", 0x18, 1), e("Error", 0x0C, 1)], ..Default::default() };
        let o = match_images(&a2, &b, false, &[Evidence::Table].into(), &[]).unwrap();
        assert!(o.pairs.is_empty());
    }

    #[test]
    fn names_are_identifiers_of_4_to_24() {
        assert_eq!(ident(b"Heli\0"), Some("Heli"));
        assert_eq!(ident(b"abc\0"), None);
        assert_eq!(ident(b"1abc\0"), None);
        assert_eq!(ident(b"a b c d\0"), None);
        assert_eq!(ident(b"abcdefghijklmnopqrstuvwxy\0"), None);
        assert_eq!(ident(b"abcd"), None);
    }
}
