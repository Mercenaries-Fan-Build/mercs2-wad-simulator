//! The strings and constants of each function, from the hash-sites file of its build
//! (`exemap hash-sites` writes `<image_id>.hashes.jsonl`; its format is in [`crate::hashsites`]).
//! The Xbox strings there are already resolved from their addresses, so they are read here and not
//! from the decompiled text.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use super::reading::Function;
use crate::xmap::parse_address;
use crate::Error;

/// Constants below this are not names or hashes (the same floor as [`crate::hashsites`]).
const CONSTANT_FLOOR: u32 = 0x10000;
/// A string is kept when it is at least this long ...
const STRING_MIN_LEN: usize = 4;
/// ... and holds at least this many letters or digits. Shorter fragments (`"0,A"`) are decoded noise.
const STRING_MIN_ALNUM: usize = 3;

/// The strings and constants of one function.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Items {
    pub strings: BTreeSet<String>,
    pub constants: BTreeSet<u32>,
}

#[derive(Deserialize)]
struct Record {
    kind: String,
    #[serde(default)]
    image_id: Option<String>,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    va: Option<String>,
    #[serde(default)]
    strings: Vec<String>,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    sites: Vec<Site>,
}

#[derive(Deserialize)]
struct Site {
    function: String,
}

/// Whether a string from the hash-sites file is text the rule keeps.
pub fn usable_string(s: &str) -> bool {
    s.len() >= STRING_MIN_LEN && s.bytes().filter(|b| b.is_ascii_alphanumeric()).count() >= STRING_MIN_ALNUM
}

/// Read the strings and constants of every function of one image. The first record must be the
/// image record, naming `image_id` and carrying `image_sha256` (the sha256 `images.tsv` gives it):
/// an export of another image or other bytes is refused. The file must end with its end record.
pub fn read_items(text: &str, what: &str, image_id: &str, image_sha256: &str) -> Result<BTreeMap<u32, Items>, Error> {
    let mut lines = text.lines().enumerate();
    let (_, first) = lines.next().ok_or_else(|| Error::new(format!("{what}: empty")))?;
    let header: Record = serde_json::from_str(first).map_err(|e| Error::new(format!("{what} line 1: {e}")))?;
    if header.kind != "image" {
        return Err(Error::new(format!("{what}: the first record is {:?}, not the image record", header.kind)));
    }
    if header.image_id.as_deref() != Some(image_id) {
        return Err(Error::new(format!("{what}: the hash-sites file is of {:?}, not {image_id}", header.image_id)));
    }
    if header.sha256.as_deref() != Some(image_sha256) {
        return Err(Error::new(format!("{what}: its sha256 is not the one images.tsv gives {image_id}")));
    }
    let mut out: BTreeMap<u32, Items> = BTreeMap::new();
    let mut ended = false;
    for (i, line) in lines {
        let at = |m: String| Error::new(format!("{what} line {}: {m}", i + 1));
        let r: Record = serde_json::from_str(line).map_err(|e| at(e.to_string()))?;
        match r.kind.as_str() {
            "function" => {
                let va = parse_address(r.va.as_deref().ok_or_else(|| at("function record has no va".into()))?)
                    .map_err(|e| at(e.to_string()))?;
                let entry = out.entry(va).or_default();
                for s in r.strings {
                    if usable_string(&s) {
                        entry.strings.insert(s);
                    }
                }
            }
            "value" => {
                let value = parse_address(r.value.as_deref().ok_or_else(|| at("value record has no value".into()))?)
                    .map_err(|e| at(e.to_string()))?;
                if value < CONSTANT_FLOOR {
                    continue;
                }
                for site in r.sites {
                    let va = parse_address(&site.function).map_err(|e| at(e.to_string()))?;
                    out.entry(va).or_default().constants.insert(value);
                }
            }
            "end" => ended = true,
            _ => {}
        }
    }
    if !ended {
        return Err(Error::new(format!("{what}: no end record; the file is truncated")));
    }
    Ok(out)
}

/// Fill each function's strings and constants from the read items. An item for a function the
/// functions export does not list is an error.
pub fn attach(functions: &mut [Function], items: &BTreeMap<u32, Items>, what: &str) -> Result<(), Error> {
    for (va, it) in items {
        let Ok(i) = functions.binary_search_by_key(va, |f| f.va) else {
            return Err(Error::new(format!("{what}: 0x{va:08x} has items but is no function of the functions export")));
        };
        functions[i].strings = it.strings.clone();
        functions[i].constants = it.constants.clone();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "{\"image_id\":\"img\",\"kind\":\"image\",\"sha256\":\"abcd\"}\n";

    #[test]
    fn strings_and_constants_are_read_per_function_and_noise_is_dropped() {
        let text = format!(
            "{HEADER}{}\n{}\n{}\n{}\n",
            r#"{"callees":[],"callers":[],"kind":"function","name":"f","strings":["MinumTim","`m","0,A"],"va":"0x00000001"}"#,
            r#"{"kind":"value","names":[],"sites":[{"function":"0x00000001","role":"cmp"},{"function":"0x00000002","role":"other"}],"value":"0x000ea42d"}"#,
            r#"{"kind":"value","names":[],"sites":[{"function":"0x00000001","role":"cmp"}],"value":"0x00000007"}"#,
            r#"{"kind":"end","functions":2}"#,
        );
        let items = read_items(&text, "t", "img", "abcd").unwrap();
        assert_eq!(items[&1].strings.iter().collect::<Vec<_>>(), vec!["MinumTim"]);
        assert_eq!(items[&1].constants.iter().copied().collect::<Vec<_>>(), vec![0xea42d], "a constant below the floor is no item");
        assert_eq!(items[&2].constants.iter().copied().collect::<Vec<_>>(), vec![0xea42d]);
    }

    #[test]
    fn a_file_of_another_image_or_other_bytes_is_refused() {
        let text = format!("{HEADER}{}\n", r#"{"kind":"end","functions":0}"#);
        assert!(read_items(&text, "t", "other", "abcd").unwrap_err().to_string().contains("not other"));
        assert!(read_items(&text, "t", "img", "ffff").unwrap_err().to_string().contains("sha256"));
    }

    #[test]
    fn a_truncated_file_is_refused() {
        let text = format!("{HEADER}");
        assert!(read_items(&text, "t", "img", "abcd").unwrap_err().to_string().contains("truncated"));
    }

    #[test]
    fn an_item_for_a_function_the_export_lacks_is_an_error() {
        let mut fs = vec![Function {
            va: 1,
            name: String::new(),
            callees: vec![],
            call_sites: vec![],
            callers: vec![],
            complete: true,
            strings: BTreeSet::new(),
            constants: BTreeSet::new(),
            counts: Default::default(),
            unread: None,
            shape: Default::default(),
            size: 0,
            thunk_target: None,
        }];
        let mut items = BTreeMap::new();
        items.insert(9u32, Items::default());
        assert!(attach(&mut fs, &items, "t").is_err());
    }
}
