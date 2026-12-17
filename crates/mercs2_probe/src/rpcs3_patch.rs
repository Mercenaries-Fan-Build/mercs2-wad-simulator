//! Decode an RPCS3 game-patch file (`patches/<serial>_patch.yml`) into the PS3 code it changes: per
//! patch, every code cave (where it hooks, the words it runs) and every in-place write.
//!
//! A PS3 fix for this engine is the specification of the same fix on PC: its addresses are VAs of the
//! PS3 executable the patch names, which `exemap translate` and the per-image Ghidra exports resolve to
//! functions. This tool turns the YAML into rows to look up and files to read.
//!
//! The file's shape (RPCS3 patch format 1.2): `PPU-<hash>:` maps each patch's title to its metadata
//! (`Games`, `Patch Version`, `Configurable Values`) and its `Patch:` list of `[type, address, value]`
//! entries. The entry types this tool reads:
//!
//! * `calloc, <address>, <N>`: the instruction at `<address>` is replaced by a branch to a new cave of
//!   `N` instructions; the entries with address 0 that follow are the cave's words, in order.
//! * `alloc, <address>, <size>`: private memory for the patch's own state.
//! * `be32` / `bef32` / `be16` / `be64` / `byte` / `utf8` with a non-zero address: a write in place.
//!
//! A value given as a string names one of the patch's `Configurable Values`; its default `Value` is
//! used.
//!
//! Output, to stdout: one tab-separated row per cave, write and allocation
//! (`patch  kind  address  words  given  text_bytes  file`). With `--out <dir>` each cave's words are
//! also written as big-endian bytes to `<dir>/<nn>_<address>.bin`, and the printable runs of five bytes
//! or more in it to `<dir>/<nn>_<address>.strings.txt` (a cave can carry a script: one of this game's
//! patches embeds 60 KB of Lua).
//!
//! Usage:
//!   mercs2_probe rpcs3-patch <patch.yml> [--out <dir>]

use serde_norway::Value;
use std::path::{Path, PathBuf};

/// One code cave: the hooked address, how many instructions it declares, and its words.
#[derive(Clone, Debug, PartialEq)]
pub struct Cave {
    pub address: u32,
    pub declared: u32,
    pub words: Vec<u32>,
}

/// One entry of a patch, as this tool reads it.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    Cave(Cave),
    /// `alloc`: address (its low bits select the protection) and size.
    Alloc { address: u32, size: u32 },
    /// A write in place: its type, address and the bytes written.
    Write { kind: String, address: u32, bytes: Vec<u8> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Patch {
    pub title: String,
    pub version: String,
    pub entries: Vec<Entry>,
}

fn as_u64(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_i64().map(|i| i as u64))
}

/// The value of an entry: a number, or the default of the configurable value a string names.
fn resolve<'a>(patch: &'a Value, title: &str, v: &'a Value) -> Result<&'a Value, String> {
    let Some(name) = v.as_str() else { return Ok(v) };
    patch
        .get("Configurable Values")
        .and_then(|c| c.get(name))
        .and_then(|c| c.get("Value"))
        .ok_or_else(|| format!("{title}: an entry's value is {name:?}, which is not one of its Configurable Values with a Value"))
}

fn write_bytes(title: &str, kind: &str, patch: &Value, value: &Value) -> Result<Vec<u8>, String> {
    let value = resolve(patch, title, value)?;
    let int = || as_u64(value).ok_or_else(|| format!("{title}: a {kind} value is {value:?}, not an integer"));
    Ok(match kind {
        "byte" => vec![int()? as u8],
        "be16" => (int()? as u16).to_be_bytes().to_vec(),
        "be32" => (int()? as u32).to_be_bytes().to_vec(),
        "be64" => int()?.to_be_bytes().to_vec(),
        "bef32" => {
            let f = value.as_f64().ok_or_else(|| format!("{title}: a bef32 value is {value:?}, not a number"))?;
            (f as f32).to_be_bytes().to_vec()
        }
        "utf8" => value.as_str().ok_or_else(|| format!("{title}: a utf8 value is {value:?}, not text"))?.as_bytes().to_vec(),
        other => return Err(format!("{title}: entry type {other:?} is not one this tool reads")),
    })
}

/// Every patch of an RPCS3 patch file, in file order.
pub fn parse(text: &str) -> Result<Vec<Patch>, String> {
    let root: Value = serde_norway::from_str(text).map_err(|e| format!("not YAML: {e}"))?;
    let map = root.as_mapping().ok_or("the file is not a YAML mapping")?;
    let mut out = Vec::new();
    for (key, group) in map {
        let key = key.as_str().unwrap_or_default();
        if !key.starts_with("PPU-") {
            continue;
        }
        let group = group.as_mapping().ok_or_else(|| format!("{key} is not a mapping of patches"))?;
        for (title, patch) in group {
            let title = title.as_str().ok_or_else(|| format!("{key}: a patch title is not text"))?.to_string();
            let version = match patch.get("Patch Version") {
                Some(Value::String(s)) => s.clone(),
                Some(v) => v.as_f64().map(|f| f.to_string()).unwrap_or_default(),
                None => String::new(),
            };
            let list = patch.get("Patch").and_then(Value::as_sequence).ok_or_else(|| format!("{title}: no Patch list"))?;
            let mut entries: Vec<Entry> = Vec::new();
            for e in list {
                let e = e.as_sequence().filter(|e| e.len() == 3).ok_or_else(|| format!("{title}: an entry is not [type, address, value]"))?;
                let kind = e[0].as_str().ok_or_else(|| format!("{title}: an entry's type is not text"))?;
                let address = as_u64(&e[1]).ok_or_else(|| format!("{title}: a {kind} entry's address is {:?}, not an integer", e[1]))? as u32;
                match kind {
                    "calloc" => {
                        let declared = as_u64(&e[2]).ok_or_else(|| format!("{title}: calloc at {address:#010x} has no instruction count"))? as u32;
                        entries.push(Entry::Cave(Cave { address, declared, words: Vec::new() }));
                    }
                    "alloc" => {
                        let size = as_u64(&e[2]).ok_or_else(|| format!("{title}: alloc at {address:#010x} has no size"))? as u32;
                        entries.push(Entry::Alloc { address, size });
                    }
                    "be32" if address == 0 => {
                        let word = as_u64(resolve(patch, &title, &e[2])?)
                            .ok_or_else(|| format!("{title}: a cave word is {:?}, not an integer", e[2]))? as u32;
                        match entries.last_mut() {
                            Some(Entry::Cave(c)) => c.words.push(word),
                            _ => return Err(format!("{title}: a be32 at address 0 does not follow a calloc")),
                        }
                    }
                    _ => entries.push(Entry::Write { kind: kind.to_string(), address, bytes: write_bytes(&title, kind, patch, &e[2])? }),
                }
            }
            for e in &entries {
                if let Entry::Cave(c) = e {
                    if c.words.len() as u32 > c.declared {
                        return Err(format!("{title}: the cave at {:#010x} declares {} instructions and gives {}", c.address, c.declared, c.words.len()));
                    }
                }
            }
            out.push(Patch { title, version, entries });
        }
    }
    if out.is_empty() {
        return Err("no PPU-<hash> group with patches".into());
    }
    Ok(out)
}

/// The cave's words as the big-endian bytes the PS3 runs.
pub fn cave_bytes(c: &Cave) -> Vec<u8> {
    c.words.iter().flat_map(|w| w.to_be_bytes()).collect()
}

/// The runs of at least `min` printable ASCII bytes (tab included) in `bytes`.
pub fn printable_runs(bytes: &[u8], min: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut run = String::new();
    for &b in bytes.iter().chain(std::iter::once(&0)) {
        if b == b'\t' || (0x20..0x7f).contains(&b) {
            run.push(b as char);
        } else {
            if run.len() >= min {
                out.push(std::mem::take(&mut run));
            }
            run.clear();
        }
    }
    out
}

/// The shortest run length reported as text.
const MIN_RUN: usize = 5;

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

fn run_inner(args: &[String]) -> Result<(), String> {
    let mut input: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" => out = Some(PathBuf::from(it.next().ok_or("--out needs a directory")?)),
            _ if a.starts_with("--") => return Err(format!("unknown flag {a}")),
            _ if input.is_none() => input = Some(PathBuf::from(a)),
            _ => return Err(format!("unexpected argument {a}")),
        }
    }
    let input = input.ok_or("usage: mercs2_probe rpcs3-patch <patch.yml> [--out <dir>]")?;
    let text = std::fs::read_to_string(&input).map_err(|e| format!("{}: {e}", input.display()))?;
    let patches = parse(&text).map_err(|e| format!("{}: {e}", input.display()))?;
    if let Some(dir) = &out {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    println!("patch\tkind\taddress\twords\tgiven\ttext_bytes\tfile");
    let mut cave_no = 0usize;
    for p in &patches {
        let name = format!("{} (v{})", p.title, p.version);
        for e in &p.entries {
            match e {
                Entry::Cave(c) => {
                    cave_no += 1;
                    let bytes = cave_bytes(c);
                    let runs = printable_runs(&bytes, MIN_RUN);
                    let text_bytes: usize = runs.iter().map(String::len).sum();
                    let mut file = String::new();
                    if let Some(dir) = &out {
                        let stem = format!("{cave_no:02}_{:08x}", c.address);
                        write_file(&dir.join(format!("{stem}.bin")), &bytes)?;
                        if !runs.is_empty() {
                            write_file(&dir.join(format!("{stem}.strings.txt")), (runs.join("\n") + "\n").as_bytes())?;
                        }
                        file = format!("{stem}.bin");
                    }
                    println!("{name}\tcave\t{:#010x}\t{}\t{}\t{text_bytes}\t{file}", c.address, c.declared, c.words.len());
                }
                Entry::Alloc { address, size } => println!("{name}\talloc\t{address:#010x}\t\t{size:#x}\t\t"),
                Entry::Write { kind, address, bytes } => {
                    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
                    println!("{name}\t{kind}\t{address:#010x}\t\t{hex}\t\t");
                }
            }
        }
    }
    Ok(())
}

pub fn run(args: &[String]) {
    if let Err(e) = run_inner(args) {
        eprintln!("rpcs3-patch: error: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
Version: 1.2

PPU-0123:
  "[Fix] One":
    Games:
      "A Game":
        BLES00000: [ 01.03 ]
    Patch Version: 1.1
    Configurable Values:
      "Scale":
        Type: double_enum
        Value: 2.5
        Allowed Values:
          "100%": 2.5
      "Profile":
        Type: long_enum
        Value: 1006649472
        Allowed Values:
          "Ultra": 1006649472
    Patch:
      - [ alloc, 0x0F000003, 0x00000100 ]
      - [ calloc, 0x006091F8, 4 ]
      - [ be32, 0x00000000, 0xEC842028 ] # comment
      - [ be32, 0x00000000, "Profile" ]
      - [ be32, 0x00000000, 0x6C6F6361 ]
      - [ be32, 0x00609258, 0xFC20F890 ]
      - [ bef32, 0x00FCFBD0, "Scale" ]
  "[Fix] Two":
    Patch Version: "5.16"
    Patch:
      - [ be32, 0x005CC4E8, 0x4BFFFAC8 ]
"#;

    #[test]
    fn caves_writes_and_allocations_are_read_in_order() {
        let p = parse(SAMPLE).unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!((p[0].title.as_str(), p[0].version.as_str()), ("[Fix] One", "1.1"));
        assert_eq!(
            p[0].entries,
            [
                Entry::Alloc { address: 0x0F00_0003, size: 0x100 },
                // Three of the four declared words are given; the configurable one is its default.
                Entry::Cave(Cave { address: 0x0060_91F8, declared: 4, words: vec![0xEC84_2028, 1_006_649_472, 0x6C6F_6361] }),
                Entry::Write { kind: "be32".into(), address: 0x0060_9258, bytes: vec![0xFC, 0x20, 0xF8, 0x90] },
                Entry::Write { kind: "bef32".into(), address: 0x00FC_FBD0, bytes: 2.5f32.to_be_bytes().to_vec() },
            ]
        );
        assert_eq!((p[1].title.as_str(), p[1].version.as_str()), ("[Fix] Two", "5.16"));
        assert_eq!(p[1].entries, [Entry::Write { kind: "be32".into(), address: 0x005C_C4E8, bytes: vec![0x4B, 0xFF, 0xFA, 0xC8] }]);
    }

    #[test]
    fn a_caves_bytes_are_big_endian_and_its_text_is_found() {
        let c = Cave { address: 0, declared: 3, words: vec![0x6C6F_6361, 0x6C20_473D, 0x0000_0001] };
        assert_eq!(cave_bytes(&c), b"local G=\0\0\0\x01");
        assert_eq!(printable_runs(&cave_bytes(&c), 5), ["local G="]);
        assert_eq!(printable_runs(b"abcd\0abcde", 5), ["abcde"]);
    }

    #[test]
    fn a_word_outside_a_cave_an_overfull_cave_and_an_unknown_value_are_refused() {
        let stray = "PPU-1:\n  \"t\":\n    Patch:\n      - [ be32, 0x00000000, 0x60000000 ]\n";
        assert!(parse(stray).unwrap_err().contains("does not follow a calloc"));
        let over = "PPU-1:\n  \"t\":\n    Patch:\n      - [ calloc, 0x10, 1 ]\n      - [ be32, 0, 1 ]\n      - [ be32, 0, 2 ]\n";
        assert!(parse(over).unwrap_err().contains("declares 1 instructions and gives 2"));
        let unknown = "PPU-1:\n  \"t\":\n    Patch:\n      - [ be32, 0x10, \"Nope\" ]\n";
        assert!(parse(unknown).unwrap_err().contains("not one of its Configurable Values"));
        assert!(parse("Version: 1.2\n").unwrap_err().contains("no PPU-"));
    }
}
