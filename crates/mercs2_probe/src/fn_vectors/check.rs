//! What a `fn-vectors` spec says must be used. A key that does not apply to its argument's kind, a number that does not
//! fit where it goes, a value that another value would overwrite: each refuses the spec, naming its line. (A key the
//! spec's grammar does not have at all is refused by serde before this runs.)

use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_norway::Value;

use super::{ArgSpec, EdgeMode, EdgesSpec, Kind, Num, Spec};

/// One step into the spec's document.
#[derive(Clone, Copy, Debug)]
pub(super) enum Seg<'a> {
    Key(&'a str),
    Index(usize),
}

use Seg::{Index, Key};

/// The 1-based line of the node at `path` in the document `text`, when there is such a node.
fn line_of(text: &str, path: &[Seg]) -> Option<usize> {
    // The parser gives a position only with an error, so: walk the document to the node and fail on it.
    At(path).deserialize(serde_norway::Deserializer::from_str(text)).err().and_then(|e| e.location()).map(|l| l.line())
}

/// `message` as an error that names the spec line of the node at `path` (or of the nearest node above it).
pub(super) fn at_line(text: &str, path: &[Seg], message: impl std::fmt::Display) -> String {
    match (0..=path.len()).rev().find_map(|n| line_of(text, &path[..n])) {
        Some(line) => format!("spec line {line}: {message}"),
        None => format!("spec: {message}"),
    }
}

#[derive(Clone, Copy)]
struct At<'p>(&'p [Seg<'p>]);

impl<'de> DeserializeSeed<'de> for At<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for At<'_> {
    type Value = ();

    // Every visit this visitor does not define is an error, which carries the node's position: that is the answer when
    // the path ends at a scalar.
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("the node the path leads to")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        let Some((Index(want), rest)) = self.0.split_first().map(|(s, r)| (*s, r)) else {
            return Err(serde::de::Error::custom("here"));
        };
        let mut i = 0;
        loop {
            let more = if i == want { seq.next_element_seed(At(rest))?.is_some() } else { seq.next_element::<IgnoredAny>()?.is_some() };
            if !more {
                return Ok(());
            }
            i += 1;
        }
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let Some((Key(want), rest)) = self.0.split_first().map(|(s, r)| (*s, r)) else {
            return Err(serde::de::Error::custom("here"));
        };
        while let Some(key) = map.next_key::<Value>()? {
            if key.as_str() == Some(want) {
                map.next_value_seed(At(rest))?;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(())
    }
}

/// A spec number that goes into `bits` bits: an unsigned value, or a negative one the bits hold as two's complement.
fn fits(n: &Num, bits: u32) -> Result<(), String> {
    let v: i128 = match n {
        Num::Int(i) => *i as i128,
        Num::Str(s) => super::parse_int(s)?,
    };
    if v < -(1i128 << (bits - 1)) || v >= 1i128 << bits {
        return Err(format!("{v} does not fit {bits} bits"));
    }
    Ok(())
}

/// The first key an argument gave that its kind does not read, and why.
fn unused_key(a: &ArgSpec) -> Option<(&'static str, String)> {
    let kind = a.kind.as_str();
    let scalar = Kind::parse(kind).is_ok();
    let buffer = matches!(kind, "in" | "out" | "inout" | "this" | "global" | "heap" | "dump");
    let fields = !a.fields.is_empty();
    // `edges: none` where no edge value is ever taken says what happens anyway; a buffer's fields do take edges
    let no_edges = matches!(EdgesSpec::mode(&a.edges), Ok(EdgeMode::None)) && !fields;
    let given = [
        ("size", a.size.is_some(), buffer),
        ("fields", fields, buffer && kind != "out"),
        ("min", a.min.is_some(), scalar),
        ("max", a.max.is_some(), scalar),
        ("default", a.default.is_some(), scalar),
        ("edges", a.edges.is_some(), scalar || no_edges || (matches!(kind, "in" | "inout" | "this" | "global" | "heap") && !fields)),
        ("fill", a.fill.is_some(), matches!(kind, "in" | "out" | "inout" | "this" | "global" | "heap")),
        ("reg", a.reg.is_some(), scalar || matches!(kind, "in" | "out" | "inout" | "this" | "ptr")),
        ("address", a.address.is_some(), matches!(kind, "global" | "dump")),
        ("to", a.to.is_some(), kind == "ptr"),
        ("at", a.at.is_some(), kind == "ptr"),
    ];
    let (key, _, _) = given.into_iter().find(|(_, set, used)| *set && !*used)?;
    let why = match key {
        "to" | "at" => "to and at belong to the ptr kind".to_string(),
        "size" => "size and fields belong to buffer kinds".to_string(),
        "fields" if !buffer => "size and fields belong to buffer kinds".to_string(),
        "fields" => "an out buffer has no input fields".to_string(),
        "address" => "address belongs to the global and dump kinds".to_string(),
        "edges" if fields => "edges on a buffer with fields does nothing (give each field its own)".to_string(),
        _ => format!("{key} does nothing for a {kind} argument"),
    };
    Some((key, why))
}

pub(super) fn check(spec: &Spec, text: &str) -> Result<(), String> {
    let fail = |path: &[Seg], message: String| Err(at_line(text, path, message));
    let number = |path: &[Seg], n: &Num, bits: u32| fits(n, bits).map_err(|e| at_line(text, path, e));

    number(&[Key("function")], &spec.function, 32)?;
    number(&[Key("fpu_cw")], &spec.fpu_cw, 16)?;
    if let Some(n) = &spec.mxcsr {
        number(&[Key("mxcsr")], n, 32)?;
    }
    let drawn = spec.generate.as_ref().is_some_and(|g| g.count.unwrap_or(0) > 0);

    let mut registers: Vec<(&str, &str)> = Vec::new();
    for (i, a) in spec.args.iter().enumerate() {
        let here = [Key("args"), Index(i)];
        let key = |k: &'static str| [Key("args"), Index(i), Key(k)];
        let kind = a.kind.as_str();
        if !matches!(kind, "in" | "out" | "inout" | "this" | "global" | "heap" | "dump" | "ptr") {
            if let Err(e) = Kind::parse(kind) {
                return fail(&key("kind"), format!("arg {}: {e}", a.name));
            }
        }
        if spec.args[..i].iter().any(|b| b.name == a.name) {
            return fail(&here, format!("two arguments are named {:?}: only the first could be given a value", a.name));
        }
        if kind == "this" && spec.args[..i].iter().any(|b| b.kind == "this") && spec.capture.iter().any(|c| c == "this") {
            return fail(&here, format!("arg {}: `capture: this` would capture only the first of two `this` arguments", a.name));
        }
        if let Some((k, why)) = unused_key(a) {
            return fail(&key(k), format!("arg {}: {why}", a.name));
        }
        if let Some(r) = &a.reg {
            if let Some((_, other)) = registers.iter().find(|(reg, _)| reg == r) {
                return fail(&key("reg"), format!("arg {}: {other} is already in {r}: one of the two values would be lost", a.name));
            }
            registers.push((r, &a.name));
        }
        if let Some(n) = &a.fill {
            number(&key("fill"), n, 8)?;
        }
        if let Some(n) = &a.address {
            number(&key("address"), n, 32)?;
        }
        let mode = EdgesSpec::mode(&a.edges).map_err(|e| at_line(text, &key("edges"), e))?;
        if let Ok(k) = Kind::parse(kind) {
            if let Some(v) = &a.default {
                super::scalar_bytes(k, v).map_err(|e| at_line(text, &key("default"), format!("arg {}: default: {e}", a.name)))?;
            }
            range(text, &here, &format!("arg {}", a.name), k, (a.min.as_ref(), a.max.as_ref()), drawn)?;
        } else if mode == EdgeMode::Bounded {
            return fail(&key("edges"), format!("arg {}: a buffer without fields has no min and max for `edges: bounded`", a.name));
        }

        for (j, f) in a.fields.iter().enumerate() {
            let field = [Key("args"), Index(i), Key("fields"), Index(j)];
            let part = |k: &'static str| [Key("args"), Index(i), Key("fields"), Index(j), Key(k)];
            let name = format!("arg {}: field {}", a.name, f.name);
            if a.fields[..j].iter().any(|g| g.name == f.name) {
                return fail(&field, format!("{name}: two fields have this name: only the first could be given a value"));
            }
            let pointer = matches!(f.kind.as_str(), "ptr" | "stub");
            let unused = [
                ("min", f.min.is_some() && pointer),
                ("max", f.max.is_some() && pointer),
                ("default", f.default.is_some() && pointer),
                ("edges", pointer && f.edges.is_some() && !matches!(EdgesSpec::mode(&f.edges), Ok(EdgeMode::None))),
                ("to", f.to.is_some() && !pointer),
                ("at", f.at.is_some() && f.kind != "ptr"),
            ];
            if let Some((k, _)) = unused.into_iter().find(|(_, u)| *u) {
                let why = match k {
                    "at" => "`at` belongs to ptr fields".to_string(),
                    "to" => "`to` belongs to ptr and stub fields".to_string(),
                    _ => format!("{k} does nothing on a {} field (a case may still set it to a number)", f.kind),
                };
                return fail(&part(k), format!("{name}: {why}"));
            }
            let width = if pointer { 4 } else { Kind::parse(&f.kind).map_err(|e| at_line(text, &part("kind"), format!("{name}: {e}")))?.width() };
            for g in &a.fields[..j] {
                let other = if matches!(g.kind.as_str(), "ptr" | "stub") { 4 } else { Kind::parse(&g.kind).map_or(4, Kind::width) };
                if f.offset < g.offset + other && g.offset < f.offset + width {
                    return fail(&field, format!("{name} overlaps field {}: its value would replace {}'s", g.name, g.name));
                }
            }
            if !pointer {
                let k = Kind::parse(&f.kind)?;
                EdgesSpec::mode(&f.edges).map_err(|e| at_line(text, &part("edges"), e))?;
                if let Some(v) = &f.default {
                    super::scalar_bytes(k, v).map_err(|e| at_line(text, &part("default"), format!("{name}: default: {e}")))?;
                }
                range(text, &field, &name, k, (f.min.as_ref(), f.max.as_ref()), drawn)?;
            }
        }
    }

    pokes(spec, text)?;
    services(spec, text)
}

/// `min` and `max` of a generated number: each must be a value the kind holds, and the draws must lie inside them.
fn range(text: &str, at: &[Seg], name: &str, kind: Kind, (min, max): (Option<&Value>, Option<&Value>), drawn: bool) -> Result<(), String> {
    let under = |key: &'static str| {
        let mut p = at.to_vec();
        p.push(Key(key));
        p
    };
    let mut ends = [None, None];
    for (i, (key, v)) in [("min", min), ("max", max)].into_iter().enumerate() {
        let Some(v) = v else { continue };
        let x = super::value_f64(v).map_err(|e| at_line(text, &under(key), format!("{name}: {key}: {e}")))?;
        if x.is_nan() {
            return Err(at_line(text, &under(key), format!("{name}: {key} is not a number")));
        }
        if kind.is_float() && v.as_str().is_some_and(|s| s.trim().starts_with("0x") || s.trim().starts_with("0X")) {
            // `default: "0x…"` is the number's bits; a bound is read as a number, so bits here would mean something else
            return Err(at_line(text, &under(key), format!("{name}: {key}: a float's {key} is a number, not raw bits")));
        }
        // the slot holds the bound in the kind's width, so a bound past it would become another number
        super::scalar_bytes(kind, v).map_err(|e| at_line(text, &under(key), format!("{name}: {key}: {e}")))?;
        ends[i] = Some(x);
    }
    let (lo, hi) = match (ends, kind.is_float() && drawn) {
        ([Some(a), Some(b)], _) => (a, b),
        // a float with one bound draws up to (or down from) the default range's other end
        ([a, b], true) => (a.unwrap_or(-1000.0), b.unwrap_or(1000.0)),
        _ => return Ok(()),
    };
    if lo > hi {
        let key = if min.is_some() { "min" } else { "max" };
        return Err(at_line(text, &under(key), format!("{name}: the range {lo}..{hi} is empty (a float's other end defaults to -1000 or 1000 when cases are drawn)")));
    }
    Ok(())
}

/// Poked bytes are written before every case; anything written over them afterwards replaces what the spec said.
fn pokes(spec: &Spec, text: &str) -> Result<(), String> {
    // (start, end, what writes there)
    let mut written: Vec<(u64, u64, String)> = Vec::new();
    for a in &spec.args {
        let Some(address) = a.address.as_ref().and_then(|n| n.get().ok()) else { continue };
        match a.kind.as_str() {
            "global" => written.push((address, address + a.size.unwrap_or(0) as u64, format!("the global {}", a.name))),
            "dump" => {
                for f in &a.fields {
                    let w = if matches!(f.kind.as_str(), "ptr" | "stub") { 4 } else { Kind::parse(&f.kind).map_or(4, Kind::width) };
                    let at = address + f.offset as u64;
                    written.push((at, at + w as u64, format!("the field {} of {}", f.name, a.name)));
                }
            }
            _ => {}
        }
    }
    let mut poked: Vec<(u64, Vec<u8>)> = Vec::new();
    for (i, p) in spec.poke.iter().enumerate() {
        let here = [Key("poke"), Index(i)];
        fits(&p.address, 32).map_err(|e| at_line(text, &here, e))?;
        let address = p.address.get()? & 0xFFFF_FFFF;
        let bytes = mercs2_formats::fn_vectors::decode_hex(&p.bytes).map_err(|e| at_line(text, &here, e))?;
        let end = address + bytes.len() as u64;
        if let Some((_, _, what)) = written.iter().find(|(b, e, _)| address < *e && *b < end) {
            return Err(at_line(text, &here, format!("poke at 0x{address:08x}: {what} is written over these bytes")));
        }
        for (start, other) in &poked {
            let (lo, hi) = (address.max(*start), end.min(*start + other.len() as u64));
            if lo < hi && (lo..hi).any(|x| bytes[(x - address) as usize] != other[(x - *start) as usize]) {
                return Err(at_line(text, &here, format!("poke at 0x{address:08x}: it replaces bytes an earlier poke wrote with others")));
            }
        }
        for (j, s) in spec.stubs.iter().flatten().enumerate() {
            let at = u64::from(crate::fn_services::stub_address(s, j)?);
            // the stub is a `ret` (1 byte) or `ret n` (3 bytes) at its address
            let len = if crate::fn_services::stub_declared_bytes(s, j)?.0 == 0 { 1 } else { 3 };
            if address < at + len && at < end {
                return Err(at_line(text, &here, format!("poke at 0x{address:08x}: it replaces the stub {}", s.name)));
            }
        }
        poked.push((address, bytes));
    }
    Ok(())
}

/// The service keys that only something else reads.
fn services(spec: &Spec, text: &str) -> Result<(), String> {
    let keys = spec.service_keys()?;
    let wanted = crate::fn_services::wanted_models(&keys)?;
    let fail = |path: &[Seg], message: String| Err(at_line(text, path, message));
    let number = |path: &[Seg], n: &Num, bits: u32| fits(n, bits).map_err(|e| at_line(text, path, e));
    if let Some(w) = &spec.win32 {
        for (key, value, bits, model) in [
            ("qpc", &w.qpc, 64, "QueryPerformanceCounter"),
            ("qpf", &w.qpf, 64, "QueryPerformanceFrequency"),
            ("thread_id", &w.thread_id, 32, "GetCurrentThreadId"),
            ("tick", &w.tick, 32, "GetTickCount"),
        ] {
            let Some(v) = value else { continue };
            number(&[Key("win32"), Key(key)], v, bits)?;
            if !wanted.contains(model) {
                return fail(&[Key("win32"), Key(key)], format!("win32.{key}: only the model of {model} reads it, and `imports` does not ask for it"));
            }
        }
    }
    if let Some(t) = &spec.thread {
        if !t.fls.is_empty() && !wanted.contains("FlsGetValue") {
            return fail(&[Key("thread"), Key("fls")], "thread.fls: only the model of FlsGetValue reads it, and `imports` does not ask for it".into());
        }
        // the 64 `TlsGetValue` slots are words of the thread block too (`TEB+0xE10`)
        if let Some(o) = t.teb.keys().find(|o| o.checked_sub(0xE10).is_some_and(|d| t.tls_slots.contains_key(&(d / 4)))) {
            return fail(&[Key("thread"), Key("teb")], format!("thread.teb: offset 0x{o:x} is TLS slot {}, which thread.tls_slots also sets: one of the two values would be lost", (o - 0xE10) / 4));
        }
        for (table, words) in [("tls_slots", &t.tls_slots), ("tls_array", &t.tls_array), ("teb", &t.teb), ("fls", &t.fls)] {
            for v in words.values() {
                // a name (`block`, a buffer) is not a number and is checked where it is read
                if v.get().is_ok() {
                    number(&[Key("thread"), Key(table)], v, 32)?;
                }
            }
        }
    }
    for (i, e) in spec.allocator.iter().flat_map(|a| a.entries.iter()).enumerate() {
        let path = |k: &'static str| [Key("allocator"), Key("entries"), Index(i), Key(k)];
        number(&path("at"), &e.at, 32)?;
        if e.op == "free" && e.size.is_some() {
            return fail(&path("size"), "allocator: a free entry reads no size".into());
        }
        if e.op == "alloc" && e.ptr.is_some() {
            return fail(&path("ptr"), "allocator: an alloc entry reads no ptr".into());
        }
    }
    for (i, s) in spec.stubs.iter().flatten().enumerate() {
        if let Some(n) = &s.at {
            number(&[Key("stubs"), Index(i), Key("at")], n, 32)?;
        }
        let returns = [Key("stubs"), Index(i), Key("returns")];
        match &s.returns {
            Some(crate::fn_services::ReturnsSpec::One(n)) => number(&returns, n, 32)?,
            Some(crate::fn_services::ReturnsSpec::Many(v)) => {
                for n in v {
                    number(&returns, n, 32)?;
                }
            }
            None => {}
        }
    }
    let loaders = wanted.contains("GetModuleHandleA") || wanted.contains("GetProcAddress");
    if spec.dump.is_some() && spec.libraries.is_none() && spec.slots.is_none() && keys.dump_maps.is_empty() && !loaders {
        return fail(&[Key("dump")], "dump: nothing in the spec reads a dump".into());
    }
    Ok(())
}
