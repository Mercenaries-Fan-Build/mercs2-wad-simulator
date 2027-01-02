//! The facts as JSON Lines: one header line, then one line per function.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{json, Value};

use super::objects::{Names, Objects};
use super::value::{Place, Val};
use super::walk::{Facts, Target, Type};
use super::Program;

/// The object's name when it is proven, and the field's names there.
fn place(names: &Names, objects: &Objects, va: u32, p: &Place) -> Value {
    let may = objects.at(names, va, &p.base);
    let only = may.only();
    let (part, fields) = only.map_or((None, Vec::new()), |o| names.at(o, p.off, p.varies));
    let fields: Vec<Value> = fields.iter().map(|f| json!({ "name": f.name, "source": f.source, "known_how": f.known_how })).collect();
    json!({
        "of": p.base.to_string(), "offset": p.off, "varies": p.varies, "object": only, "part": part.map(|(object, offset)| json!({ "object": object, "offset": offset })),
        "may_be": if only.is_none() && !may.objects.is_empty() { json!({ "objects": may.objects, "something_else": may.other }) } else { Value::Null },
        "fields": fields,
    })
}

fn value(names: &Names, objects: &Objects, va: u32, v: &Val) -> Value {
    match v {
        Val::Unknown => Value::Null,
        Val::Const(c) => json!({ "number": format!("0x{c:x}") }),
        Val::At(p) => place(names, objects, va, p),
    }
}

fn target(names: &Names, objects: &Objects, va: u32, t: &Target) -> Value {
    match t {
        Target::Function(f) => json!({ "kind": "function", "function": format!("0x{f:08x}") }),
        Target::Table { object, slot } => json!({ "kind": "table", "slot": slot, "through": place(names, objects, va, object) }),
        Target::Slot(a) => json!({ "kind": "slot", "address": format!("0x{a:08x}") }),
        Target::Pointer(p) => json!({ "kind": "pointer", "through": place(names, objects, va, p) }),
        Target::Unknown => json!({ "kind": "unknown" }),
    }
}

/// One place in memory while its accesses are gathered.
struct Touched {
    at: Value,
    types: BTreeSet<Type>,
    read_at: Vec<String>,
    written_at: Vec<String>,
}

/// The direct calls of a function.
#[derive(Clone, Copy, Debug, Default)]
pub struct Callers {
    pub read: usize,
    /// Calls from code that belongs to no function, which is not read.
    pub not_read: usize,
    /// Of those read, how many are seen to use what the function leaves in `EAX`, and in `XMM0`. A use can be missed.
    pub use_eax: usize,
    pub use_xmm0: usize,
}

/// One function.
pub fn function(names: &Names, objects: &Objects, image_id: &str, va: u32, f: &Facts, callers: Callers) -> Value {
    let arguments: Vec<Value> = f
        .summary
        .params
        .iter()
        .map(|(q, types)| {
            let base = super::value::Base::Param(*q);
            let may = objects.at(names, va, &base);
            json!({ "where": q.to_string(), "types": Type::names(types), "object": may.only() })
        })
        .collect();
    let mut memory: BTreeMap<(String, i32, bool), Touched> = BTreeMap::new();
    for a in &f.accesses {
        let e = memory.entry((a.place.base.to_string(), a.place.off, a.place.varies)).or_insert_with(|| Touched { at: place(names, objects, va, &a.place), types: BTreeSet::new(), read_at: Vec::new(), written_at: Vec::new() });
        e.types.insert(a.ty);
        let site = format!("0x{:08x}", a.site);
        if a.read {
            e.read_at.push(site.clone());
        }
        if a.write {
            e.written_at.push(site);
        }
    }
    let memory: Vec<Value> = memory
        .into_values()
        .map(|Touched { mut at, mut types, read_at, written_at }| {
            if f.pointers.iter().any(|p| p.base.to_string() == at["of"] && at["offset"] == p.off && at["varies"] == p.varies) {
                types.insert(Type::Pointer);
            }
            at["types"] = json!(Type::names(&types));
            at["read_at"] = json!(read_at);
            at["written_at"] = json!(written_at);
            at
        })
        .collect();
    let calls: Vec<Value> = f
        .calls
        .iter()
        .map(|c| {
            let passes: Vec<Value> = c.passes.iter().map(|(q, v)| json!({ "argument": q.to_string(), "value": value(names, objects, va, v) })).collect();
            let proven: Vec<Value> = names
                .sites
                .iter()
                .filter(|s| s.image_id == image_id && s.site == c.site)
                .map(|s| json!({ "function": format!("0x{:08x}", s.callee), "table": s.table.map(|(t, _)| format!("0x{t:08x}")), "goes_on": s.goes_on, "note": s.note, "evidence": s.evidence }))
                .collect();
            json!({ "site": format!("0x{:08x}", c.site), "target": target(names, objects, va, &c.target), "proven": proven, "ends_with_it": c.tail, "passes": passes })
        })
        .collect();
    json!({
        "function": format!("0x{va:08x}"),
        "arguments": arguments,
        "takes_off_the_stack": f.summary.cleans,
        "returns": {
            "eax_untouched": f.leaves_eax, "xmm0_untouched": f.leaves_xmm0, "float": f.summary.fpu.map(|n| n == 1),
            "callers": callers.read, "callers_not_read": callers.not_read, "callers_using_eax": callers.use_eax,
            "callers_using_xmm0": if f.leaves_xmm0 { 0 } else { callers.use_xmm0 }, "comes_back": f.summary.returns,
        },
        "stack_checked": f.stack_checked,
        "changes": super::value::REGISTER_NAMES.iter().zip(f.summary.keeps).filter(|(_, keeps)| !keeps).map(|(r, _)| *r).collect::<Vec<_>>(),
        "not_followed": f.not_followed.map(|(site, why)| json!({ "site": format!("0x{site:08x}"), "why": why })),
        "memory": memory,
        "calls": calls,
    })
}

/// Every function of `program`, a line each. `not_read` counts the calls of a function from code that belongs to none.
pub fn lines(program: &Program, names: &Names, objects: &Objects, image_id: &str, not_read: &HashMap<u32, usize>, only: Option<&BTreeSet<u32>>) -> Vec<Value> {
    let callers = program.callers();
    let calls = |va: u32| {
        let from = callers.get(&va).map_or(&[][..], Vec::as_slice);
        let using = |used: fn(&Facts) -> &BTreeSet<u32>| from.iter().filter(|(f, n)| used(&program.facts[f]).contains(&program.facts[f].calls[*n].site)).count();
        Callers { read: from.len(), not_read: not_read.get(&va).copied().unwrap_or(0), use_eax: using(|f| &f.results_used), use_xmm0: using(|f| &f.xmm0_used) }
    };
    program
        .facts
        .iter()
        .filter(|(va, _)| only.is_none_or(|o| o.contains(va)))
        .map(|(va, f)| function(names, objects, image_id, *va, f, calls(*va)))
        .collect()
}
