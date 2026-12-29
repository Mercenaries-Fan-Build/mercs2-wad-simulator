//! The offsets and small numbers of a decompiled function, read from its text in two ways.
//!
//! * [`Source::Typed`] uses the types the decompiler declares. `p[5]` on a pointer to 4-byte items is
//!   offset 20; `p + 5` on such a pointer is offset 20; `(int *)p + 5` is offset 20 (5 items of `int`).
//!   A variable declared as a plain integer used as an address (`local + 0xc`) is a byte offset.
//! * [`Source::Rough`] ignores the declared types: `+ n` is n bytes, `[n]` is 4n bytes, and `(T *)p + n`
//!   is n bytes.
//!
//! Both sources read the same patterns: `*(T *)(base + n)` and `(T *)(base + n)` (n bytes, `base` a
//! local), `(T *)(*base + n)` (n bytes past a loaded pointer), `base->field_0xNN` (NN bytes), and the
//! small numbers of the body (below 0x100, integers only), with the operands of the patterns above
//! left out. Declarations are read from the signature and from the statements at the top of the body.
//! Names that the decompiler gives to globals (`DAT_`, `FUN_`, ...) are absolute addresses: the typed
//! source counts nothing for them, the rough source counts them as the text reads.

use std::collections::{BTreeMap, HashMap};

/// The two readings of the decompiled text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Typed,
    Rough,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Typed => "typed",
            Source::Rough => "rough",
        }
    }
}

/// One feature of a function's shape: a byte offset, or a small number with its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Feature {
    Offset(u32),
    Number(u32),
}

/// How often each feature occurs in one function, under each source.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub typed: BTreeMap<Feature, u32>,
    pub rough: BTreeMap<Feature, u32>,
}

impl Counts {
    pub fn of(&self, source: Source) -> &BTreeMap<Feature, u32> {
        match source {
            Source::Typed => &self.typed,
            Source::Rough => &self.rough,
        }
    }
}

/// Numbers at or above this are not counted as small numbers (addresses, hashes and masks).
pub const SMALL_NUMBER_LIMIT: u32 = 0x100;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Tok {
    Ident(String),
    Int(u32),
    Punct(char),
    Arrow,
    /// A string, a character, a float, or a number too large for `u32`.
    Other,
}

/// Count the features of one function's decompiled text under both sources.
pub fn count(decomp: &str) -> Counts {
    let toks = tokenize(decomp);
    let Some(body) = toks.iter().position(|t| *t == Tok::Punct('{')) else {
        return Counts::default();
    };
    let mut decls = Declarations::default();
    read_signature(&toks[..body], &mut decls);
    let skip = read_body_declarations(&toks, body, &mut decls);
    Counts {
        typed: scan(&toks, body, &decls, &skip, Source::Typed),
        rough: scan(&toks, body, &decls, &skip, Source::Rough),
    }
}

fn tokenize(text: &str) -> Vec<Tok> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if b[i..].starts_with(b"/*") {
            i = find(b, i + 2, b"*/").map_or(b.len(), |end| end + 2);
        } else if b[i..].starts_with(b"//") {
            i = find(b, i + 2, b"\n").unwrap_or(b.len());
        } else if c == b'"' || c == b'\'' {
            i = skip_quoted(b, i);
            out.push(Tok::Other);
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(Tok::Ident(text[start..i].to_string()));
        } else if c.is_ascii_digit() {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.') {
                i += 1;
            }
            out.push(number(&text[start..i]));
        } else if b[i..].starts_with(b"->") {
            out.push(Tok::Arrow);
            i += 2;
        } else {
            out.push(Tok::Punct(c as char));
            i += 1;
        }
    }
    out
}

fn find(b: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    (from..b.len()).find(|&k| b[k..].starts_with(needle))
}

/// The index just past a quoted literal that starts at `i` (a backslash escapes the next byte).
fn skip_quoted(b: &[u8], i: usize) -> usize {
    let quote = b[i];
    let mut k = i + 1;
    while k < b.len() && b[k] != quote {
        k += if b[k] == b'\\' { 2 } else { 1 };
    }
    (k + 1).min(b.len())
}

/// An integer literal that fits `u32`; floats and oversized numbers are [`Tok::Other`].
fn number(s: &str) -> Tok {
    let digits = s.trim_end_matches(['u', 'U', 'l', 'L']);
    let value = match digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X")) {
        Some(hex) => u32::from_str_radix(hex, 16).ok(),
        None if digits.bytes().all(|b| b.is_ascii_digit()) => digits.parse::<u32>().ok(),
        None => None,
    };
    value.map_or(Tok::Other, Tok::Int)
}

/// The declared type of each local and parameter that the counting needs.
#[derive(Default)]
struct Declarations {
    /// The size of the items a name indexes, for every pointer and array whose items have a known size.
    item_size: HashMap<String, u32>,
}

const KEYWORDS: [&str; 10] = ["return", "goto", "else", "do", "case", "default", "break", "continue", "if", "while"];

/// The size in bytes of a declared base type (32-bit pointers, 4 bytes).
fn size_of_base(base: &str) -> Option<u32> {
    match base {
        "byte" | "bool" | "char" | "uchar" | "undefined" | "undefined1" => Some(1),
        "short" | "ushort" | "undefined2" | "word" | "wchar_t" => Some(2),
        "int" | "uint" | "long" | "ulong" | "float" | "undefined4" | "dword" | "pointer" => Some(4),
        "longlong" | "ulonglong" | "double" | "undefined8" | "qword" => Some(8),
        _ => None,
    }
}

/// A declaration `TYPE *...NAME` or `TYPE NAME`, optionally with `[N]`, read from a statement.
/// Returns the type's size (None when unknown), the pointer depth, the name, and whether it is an array.
fn declaration(seg: &[Tok]) -> Option<(String, Option<u32>, usize, bool)> {
    let (core, array) = match seg {
        [head @ .., Tok::Punct('['), Tok::Int(_), Tok::Punct(']')] => (head, true),
        _ => (seg, false),
    };
    let idents: Vec<&String> = core
        .iter()
        .filter_map(|t| match t {
            Tok::Ident(s) => Some(s),
            _ => None,
        })
        .collect();
    let stars = core.iter().filter(|t| **t == Tok::Punct('*')).count();
    let shape_ok = core.len() == idents.len() + stars && idents.len() == 2 && (stars == 0 || core[1] == Tok::Punct('*'));
    if !shape_ok || KEYWORDS.contains(&idents[0].as_str()) {
        return None;
    }
    let depth = if stars == 0 { 0 } else { stars };
    let size = if depth >= 2 { Some(4) } else { size_of_base(idents[0]) };
    Some((idents[1].clone(), size, depth, array))
}

impl Declarations {
    fn add(&mut self, name: String, size: Option<u32>, depth: usize, array: bool) {
        if depth == 0 && !array {
            return;
        }
        let item = if depth >= 2 { Some(4) } else { size };
        if let Some(item) = item {
            self.item_size.insert(name, item);
        }
    }
}

/// The parameters of the signature (the first parenthesis group).
fn read_signature(sig: &[Tok], decls: &mut Declarations) {
    let Some(open) = sig.iter().position(|t| *t == Tok::Punct('(')) else {
        return;
    };
    let mut depth = 0;
    let mut start = open + 1;
    for (k, t) in sig.iter().enumerate().skip(open) {
        match t {
            Tok::Punct('(') => depth += 1,
            Tok::Punct(')') => {
                depth -= 1;
                if depth == 0 {
                    add_param(&sig[start..k], decls);
                    return;
                }
            }
            Tok::Punct(',') if depth == 1 => {
                add_param(&sig[start..k], decls);
                start = k + 1;
            }
            _ => {}
        }
    }
}

fn add_param(seg: &[Tok], decls: &mut Declarations) {
    if let Some((name, size, depth, array)) = declaration(seg) {
        decls.add(name, size, depth, array);
    }
}

/// The body's declarations: statements of the form `TYPE *NAME;` between `;`, `{` and `}`. Returns the
/// tokens they cover, which the counting leaves out.
fn read_body_declarations(toks: &[Tok], body: usize, decls: &mut Declarations) -> Vec<bool> {
    let mut skip = vec![false; toks.len()];
    let mut start = body + 1;
    for k in body + 1..toks.len() {
        if !matches!(toks[k], Tok::Punct(';') | Tok::Punct('{') | Tok::Punct('}')) {
            continue;
        }
        if toks[k] == Tok::Punct(';') {
            if let Some((name, size, depth, array)) = declaration(&toks[start..k]) {
                decls.add(name, size, depth, array);
                skip[start..=k].iter_mut().for_each(|s| *s = true);
            }
        }
        start = k + 1;
    }
    skip
}

/// Whether a name is one the decompiler gives a global or a function (an absolute address).
fn is_global(name: &str) -> bool {
    ["DAT_", "_DAT_", "PTR_", "FUN_", "LAB_", "thunk_", "switchD_", "caseD_", "s_", "u_", "SUB_"]
        .iter()
        .any(|p| name.starts_with(p))
}

/// The features of the body from `from` on, under one source.
fn scan(toks: &[Tok], from: usize, decls: &Declarations, skip: &[bool], source: Source) -> BTreeMap<Feature, u32> {
    let mut out = BTreeMap::new();
    let mut i = from;
    while i < toks.len() {
        if skip[i] {
            i += 1;
            continue;
        }
        let used = match_pattern(toks, i, decls, source, &mut out);
        if used > 0 {
            i += used;
            continue;
        }
        if let Tok::Int(v) = toks[i] {
            if v < SMALL_NUMBER_LIMIT {
                *out.entry(Feature::Number(v)).or_insert(0) += 1;
            }
        }
        i += 1;
    }
    out
}

fn add_offset(out: &mut BTreeMap<Feature, u32>, offset: u32) {
    *out.entry(Feature::Offset(offset)).or_insert(0) += 1;
}

/// The tokens of an offset pattern starting at `i`, or 0 when none starts there. Adds its features.
fn match_pattern(toks: &[Tok], i: usize, decls: &Declarations, source: Source, out: &mut BTreeMap<Feature, u32>) -> usize {
    if let Some(used) = match_cast(toks, i, decls, source, out) {
        return used;
    }
    match &toks[i] {
        Tok::Ident(name) if name.starts_with("field_0x") => {
            if let Ok(v) = u32::from_str_radix(&name["field_0x".len()..], 16) {
                add_offset(out, v);
            }
            1
        }
        Tok::Ident(name) => match_indexed(toks, name, i, decls, source, out).max(match_plus(toks, name, i, decls, source, out)),
        _ => 0,
    }
}

/// `name[n]`: `n` items of the declared size (typed), or 4n bytes (rough).
fn match_indexed(toks: &[Tok], name: &str, i: usize, decls: &Declarations, source: Source, out: &mut BTreeMap<Feature, u32>) -> usize {
    let (Some(Tok::Punct('[')), Some(Tok::Int(n)), Some(Tok::Punct(']'))) = (toks.get(i + 1), toks.get(i + 2), toks.get(i + 3)) else {
        return 0;
    };
    match source {
        Source::Typed => {
            if !is_global(name) {
                if let Some(size) = decls.item_size.get(name) {
                    add_offset(out, n * size);
                }
            }
        }
        Source::Rough => add_offset(out, 4 * n),
    }
    4
}

/// `name + n`: `n` items of the declared size when `name` points (typed), else `n` bytes.
fn match_plus(toks: &[Tok], name: &str, i: usize, decls: &Declarations, source: Source, out: &mut BTreeMap<Feature, u32>) -> usize {
    let (Some(Tok::Punct('+')), Some(Tok::Int(n))) = (toks.get(i + 1), toks.get(i + 2)) else {
        return 0;
    };
    if is_global(name) {
        if source == Source::Rough {
            add_offset(out, *n);
        }
        return 3;
    }
    let scale = match source {
        Source::Typed => decls.item_size.get(name).copied().unwrap_or(1),
        Source::Rough => 1,
    };
    add_offset(out, n * scale);
    3
}

/// A cast to a pointer type, `(T *)`, followed by `(base + n)`, `(*base + n)`, `(base)`, or by `base + n`
/// (the cast arithmetic: `n` items of `T`). Returns the tokens used, or None when no cast starts at `i`.
fn match_cast(toks: &[Tok], i: usize, decls: &Declarations, source: Source, out: &mut BTreeMap<Feature, u32>) -> Option<usize> {
    let (base, depth, after) = cast_type(toks, i)?;
    match toks.get(after)? {
        Tok::Punct('(') => {
            let close = group_end(toks, after)?;
            let inner = &toks[after + 1..close];
            let used = close + 1 - i;
            match inner {
                [Tok::Int(_)] => {}
                [Tok::Ident(name)] if !is_global(name) => add_offset(out, 0),
                [Tok::Ident(name), Tok::Punct('+'), Tok::Int(n)] if !is_global(name) => {
                    let scale = match source {
                        Source::Typed => decls.item_size.get(name).copied().unwrap_or(1),
                        Source::Rough => 1,
                    };
                    add_offset(out, n * scale);
                }
                [Tok::Punct('*'), Tok::Ident(name), Tok::Punct('+'), Tok::Int(n)] if !is_global(name) => add_offset(out, *n),
                // An integer cast of a variable is a byte address in both sources: `(int)p + 0x14`.
                [Tok::Punct('('), Tok::Ident(_), Tok::Punct(')'), Tok::Ident(name), Tok::Punct('+'), Tok::Int(n)] if !is_global(name) => {
                    add_offset(out, *n)
                }
                _ => return None,
            }
            Some(used)
        }
        Tok::Ident(name) if !is_global(name) => match (toks.get(after + 1), toks.get(after + 2)) {
            (Some(Tok::Punct('+')), Some(Tok::Int(n))) => {
                let item = match source {
                    Source::Typed => item_of_cast(base, depth).unwrap_or(1),
                    Source::Rough => 1,
                };
                add_offset(out, n * item);
                Some(after + 3 - i)
            }
            _ => None,
        },
        _ => None,
    }
}

/// The base name, pointer depth and index just past `( TYPE *... )` at `i`.
fn cast_type(toks: &[Tok], i: usize) -> Option<(String, usize, usize)> {
    let Tok::Ident(base) = toks.get(i + 1)? else {
        return None;
    };
    let mut k = i + 2;
    let mut depth = 0;
    while toks.get(k) == Some(&Tok::Punct('*')) {
        depth += 1;
        k += 1;
    }
    if depth == 0 || toks.get(k) != Some(&Tok::Punct(')')) || toks.get(i) != Some(&Tok::Punct('(')) {
        return None;
    }
    Some((base.clone(), depth, k + 1))
}

/// The size of the items a cast pointer points to.
fn item_of_cast(base: String, depth: usize) -> Option<u32> {
    if depth >= 2 {
        Some(4)
    } else {
        size_of_base(&base)
    }
}

/// The index of the parenthesis that closes the one at `open`.
fn group_end(toks: &[Tok], open: usize) -> Option<usize> {
    let mut depth = 0;
    for (k, t) in toks.iter().enumerate().skip(open) {
        match t {
            Tok::Punct('(') => depth += 1,
            Tok::Punct(')') => {
                depth -= 1;
                if depth == 0 {
                    return Some(k);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offsets(counts: &BTreeMap<Feature, u32>) -> Vec<(u32, u32)> {
        counts
            .iter()
            .filter_map(|(f, n)| match f {
                Feature::Offset(v) => Some((*v, *n)),
                Feature::Number(_) => None,
            })
            .collect()
    }

    const POINTER_BODY: &str = "\nvoid FUN_00401000(int *in_EAX)\n\n{\n  int *piVar1;\n  \n  piVar1 = in_EAX;\n  piVar1[5] = 1;\n  piVar1 = piVar1 + 2;\n  *(int *)((int)in_EAX + 0x14) = 3;\n  return;\n}\n";

    #[test]
    fn typed_scales_an_index_and_an_addition_on_a_pointer_to_int() {
        let c = count(POINTER_BODY);
        // piVar1[5] and the cast of (int)in_EAX + 0x14 are 20 bytes each; piVar1 + 2 is 8 bytes when
        // typed. Rough reads piVar1 + 2 as 2 bytes and piVar1[5] as 4 * 5 bytes.
        assert_eq!(offsets(&c.typed), vec![(8, 1), (20, 2)]);
        assert_eq!(offsets(&c.rough), vec![(2, 1), (20, 2)]);
    }

    #[test]
    fn cast_arithmetic_is_scaled_by_the_cast_type_only_when_typed() {
        let text = "\nvoid FUN_00401000(int p)\n\n{\n  (int *)p + 5;\n  return;\n}\n";
        let c = count(text);
        assert_eq!(offsets(&c.typed), vec![(20, 1)]);
        assert_eq!(offsets(&c.rough), vec![(5, 1)]);
    }

    #[test]
    fn a_plain_integer_used_as_an_address_is_a_byte_offset_in_both() {
        let text = "\nvoid FUN_00401000(void)\n\n{\n  int local_c8;\n  FUN_00402000(local_c8 + 0xc);\n  return;\n}\n";
        let c = count(text);
        assert_eq!(offsets(&c.typed), vec![(12, 1)]);
        assert_eq!(offsets(&c.rough), vec![(12, 1)]);
    }

    #[test]
    fn a_vtable_call_reads_its_slot_offset_through_the_loaded_pointer() {
        let text = "\nundefined4 FUN_00401000(int *unaff_r26)\n\n{\n  (**(code **)(*unaff_r26 + 0xc))();\n  return 0;\n}\n";
        assert_eq!(offsets(&count(text).typed), vec![(12, 1)]);
    }

    #[test]
    fn field_names_and_globals_are_read_as_the_text_gives_them() {
        let text = "\nvoid FUN_00401000(int *p)\n\n{\n  p->field_0x8 = DAT_00b9b664 + 4;\n  return;\n}\n";
        let c = count(text);
        assert_eq!(offsets(&c.typed), vec![(8, 1)]);
        assert_eq!(offsets(&c.rough), vec![(4, 1), (8, 1)]);
    }

    #[test]
    fn small_numbers_count_and_large_ones_do_not() {
        let text = "\nvoid FUN_00401000(void)\n\n{\n  FUN_00402000(7, 0x1000, 0x13);\n  return;\n}\n";
        let c = count(text);
        let numbers: Vec<(u32, u32)> = c
            .typed
            .iter()
            .filter_map(|(f, n)| match f {
                Feature::Number(v) => Some((*v, *n)),
                Feature::Offset(_) => None,
            })
            .collect();
        assert_eq!(numbers, vec![(7, 1), (19, 1)]);
    }

    #[test]
    fn a_text_without_a_body_counts_nothing() {
        assert_eq!(count(""), Counts::default());
    }
}
