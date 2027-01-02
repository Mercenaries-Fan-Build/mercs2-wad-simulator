//! Reading a build's functions: the functions export gives each function's direct calls and its
//! imports; the strings and constants come from the hash-sites file (see [`super::items`]).

use std::collections::BTreeSet;
use std::path::Path;

use serde::Deserialize;

use super::items::{attach, read_items};
use super::offsets::{count, Counts};
use super::shape::Shape;
use crate::annotate::read_functions;
use crate::images::Images;
use crate::xmap::parse_address;
use crate::Error;

#[derive(Deserialize)]
struct RawRecord {
    kind: String,
    #[serde(default)]
    va: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    callees: Vec<String>,
    #[serde(default)]
    callers: Vec<RawCaller>,
    /// The decompiled text (null where the decompiler failed on the function).
    #[serde(default)]
    decomp: Option<String>,
    /// Why the decompiler failed on the function (null when it did not).
    #[serde(default)]
    decomp_error: Option<String>,
    #[serde(default)]
    size: Option<u32>,
    #[serde(default)]
    thunk_target: Option<String>,
}

#[derive(Deserialize)]
struct RawCaller {
    /// Null where the reference sits in no function (a site in data); such a site has no caller.
    function: Option<String>,
}

/// One function of a functions export, with its direct calls and, once attached, its strings and
/// constants.
#[derive(Clone, Debug)]
pub struct Function {
    pub va: u32,
    pub name: String,
    /// Direct callees, each once, in call-list order.
    pub callees: Vec<u32>,
    /// Every direct call site with an address, sorted with repeats: a callee called twice is listed twice.
    pub call_sites: Vec<u32>,
    /// Direct callers, each once.
    pub callers: Vec<u32>,
    /// False when the call list holds an indirect or computed call.
    pub complete: bool,
    /// The string literals and identifier strings of the function (hash-sites file).
    pub strings: BTreeSet<String>,
    /// The 32-bit constants of the function (hash-sites file).
    pub constants: BTreeSet<u32>,
    /// The offsets and small numbers of the decompiled text, under both sources ([`super::offsets`]).
    pub counts: Counts,
    /// The decompiler's error when it failed on the function (its counts are then empty), else None.
    pub unread: Option<String>,
    /// The weighted shape vector under the chosen source ([`super::shape::attach`]); empty until then.
    pub shape: Shape,
    /// The body size in bytes the functions export gives (the span of the function's address set).
    pub size: u32,
    /// The address a thunk jumps to. None for a function that is no thunk, and for a thunk to an import
    /// (`ext:` or `sys:` in the export), which has no address in this image.
    pub thunk_target: Option<u32>,
}

/// A function's counts and, when the decompiler failed on it, its error. A failed function has no text, so
/// no counts, and no shape: the shape witness cannot speak about it, and the tables count it.
fn read_decomp(r: &RawRecord, at: &dyn Fn(String) -> Error) -> Result<(Counts, Option<String>), Error> {
    match (&r.decomp, &r.decomp_error) {
        (Some(text), error) => Ok((count(text), error.clone())),
        (None, Some(error)) => Ok((Counts::default(), Some(error.clone()))),
        (None, None) => Err(at("function record has neither \"decomp\" text nor a \"decomp_error\"".into())),
    }
}

/// Read a functions export into its functions, checked for completeness by [`read_functions`].
/// Strings and constants are left empty; [`super::items::attach`] fills them.
pub fn parse_export(text: &str, what: &str) -> Result<Vec<Function>, Error> {
    read_functions(text, what)?;
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let at = |m: String| Error::new(format!("{what} line {}: {m}", i + 1));
        let r: RawRecord = serde_json::from_str(line).map_err(|e| at(e.to_string()))?;
        if r.kind != "function" {
            continue;
        }
        let va_text = r.va.as_deref().ok_or_else(|| at("function record has no va".into()))?;
        let va = parse_address(va_text).map_err(|e| at(e.to_string()))?;
        let mut callees = BTreeSet::new();
        let mut call_sites = Vec::new();
        let mut complete = true;
        for entry in &r.callees {
            if entry.starts_with("0x") {
                let va = parse_address(entry).map_err(|e| at(e.to_string()))?;
                callees.insert(va);
                call_sites.push(va);
            } else if entry.starts_with('*') || entry == "?" {
                complete = false;
            } else if !entry.starts_with("ext:") && !entry.starts_with("sys:") {
                return Err(at(format!("call {entry:?} is of no known form")));
            }
        }
        let mut callers = BTreeSet::new();
        for c in &r.callers {
            if let Some(function) = &c.function {
                callers.insert(parse_address(function).map_err(|e| at(e.to_string()))?);
            }
        }
        let (counts, unread) = read_decomp(&r, &at)?;
        let size = r.size.ok_or_else(|| at("function record has no size".into()))?;
        let thunk_target = match r.thunk_target.as_deref() {
            None => None,
            Some(t) if t.starts_with("0x") => Some(parse_address(t).map_err(|e| at(e.to_string()))?),
            Some(t) if t.starts_with("ext:") || t.starts_with("sys:") => None,
            Some(t) => return Err(at(format!("thunk target {t:?} is of no known form"))),
        };
        out.push(Function {
            va,
            name: r.name.unwrap_or_default(),
            callees: callees.into_iter().collect(),
            call_sites: {
                call_sites.sort_unstable();
                call_sites
            },
            callers: callers.into_iter().collect(),
            complete,
            strings: BTreeSet::new(),
            constants: BTreeSet::new(),
            counts,
            unread,
            shape: Shape::default(),
            size,
            thunk_target,
        });
    }
    Ok(out)
}

/// Read one build's functions with their strings and constants attached. `functions` is the build's
/// functions export and `hashes` its hash-sites file; the export must be of `expected`, and its
/// program sha256 must be the one `images` gives it.
pub fn read_build(functions: &Path, hashes: &Path, expected: &str, images: &Images) -> Result<Vec<Function>, Error> {
    let what = functions.display().to_string();
    let text = std::fs::read_to_string(functions).map_err(|e| Error::new(format!("cannot read {what}: {e}")))?;
    let header = read_functions(&text, &what)?;
    if header.image_id != expected {
        return Err(Error::new(format!("{what} is the export of {}, the known matches name {expected}", header.image_id)));
    }
    let image = images.image(expected).ok_or_else(|| Error::new(format!("images.tsv has no image {expected}")))?;
    if header.program_sha256 != image.sha256 {
        return Err(Error::new(format!("{what}: its program_sha256 is not the sha256 images.tsv gives {expected}")));
    }
    let mut list = parse_export(&text, &what)?;
    let hashes_what = hashes.display().to_string();
    let hashes_text = std::fs::read_to_string(hashes).map_err(|e| Error::new(format!("cannot read {hashes_what}: {e}")))?;
    let items = read_items(&hashes_text, &hashes_what, expected, &image.sha256)?;
    attach(&mut list, &items, &hashes_what)?;
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_are_read_once_and_indirect_calls_make_a_list_incomplete() {
        let text = concat!(
            "{\"kind\":\"image\",\"image_id\":\"x\",\"program_sha256\":\"00\",\"functions\":2}\n",
            "{\"kind\":\"function\",\"va\":\"0x00000001\",\"name\":\"f\",\"name_source\":\"DEFAULT\",\"thunk\":false,\"size\":4,",
            "\"callees\":[\"0x00000002\",\"0x00000002\",\"ext:D3D.DLL!Draw\"],\"callers\":[{\"site\":\"0x9\",\"function\":null},{\"site\":\"0xa\",\"function\":\"0x00000003\"}],\"decomp\":\"\"}\n",
            "{\"kind\":\"function\",\"va\":\"0x00000002\",\"name\":\"g\",\"name_source\":\"DEFAULT\",\"thunk\":false,\"size\":4,\"callees\":[\"*0x00000001\"],\"callers\":[],\"decomp\":\"\"}\n",
            "{\"kind\":\"end\",\"functions\":2}\n",
        );
        let f = parse_export(text, "t").unwrap();
        assert_eq!(f[0].callees, vec![2]);
        assert_eq!(f[0].call_sites, vec![2, 2], "a callee called twice is two call sites");
        assert_eq!(f[0].callers, vec![3], "a null caller is no caller");
        assert!(f[0].complete);
        assert!(!f[1].complete, "an indirect call makes the list incomplete");
    }

    fn one_function(decomp_fields: &str) -> String {
        format!(
            "{{\"kind\":\"image\",\"image_id\":\"x\",\"program_sha256\":\"00\",\"functions\":1}}\n\
             {{\"kind\":\"function\",\"va\":\"0x00000001\",\"name\":\"f\",\"name_source\":\"DEFAULT\",\"thunk\":false,\"size\":4,\
             \"callees\":[],\"callers\":[],{decomp_fields}}}\n{{\"kind\":\"end\",\"functions\":1}}\n"
        )
    }

    #[test]
    fn a_function_the_decompiler_failed_on_is_marked_unread_and_a_record_with_neither_is_refused() {
        let failed = one_function("\"decomp\":null,\"decomp_error\":\"process: timeout\"");
        let f = parse_export(&failed, "t").unwrap();
        assert_eq!(f[0].unread.as_deref(), Some("process: timeout"));
        assert_eq!(f[0].counts, Counts::default());
        let neither = one_function("\"decomp\":null,\"decomp_error\":null");
        let err = parse_export(&neither, "t").unwrap_err().to_string();
        assert!(err.contains("neither"), "{err}");
    }

    #[test]
    fn a_thunk_reads_its_address_and_a_thunk_to_an_import_has_none() {
        let thunk = |target: &str| one_function(&format!("\"decomp\":\"\",\"thunk_target\":{target}"));
        let to_address = parse_export(&thunk("\"0x024e9be0\""), "t").unwrap();
        assert_eq!(to_address[0].thunk_target, Some(0x024e_9be0));
        assert_eq!(to_address[0].size, 4);
        let to_import = parse_export(&thunk("\"ext:KERNEL32.DLL!Sleep\""), "t").unwrap();
        assert_eq!(to_import[0].thunk_target, None, "an import is no address");
        let unknown = parse_export(&thunk("\"sideways\""), "t");
        assert!(unknown.unwrap_err().to_string().contains("no known form"));
    }
}
