//! `0x65C180`, the native reader of the `CoverHintOffset` component, against the exe's own bytes
//! (`tests/fn_vectors/0065c180_a.yaml` and `_b.yaml`).

use mercs2_ai::cover::{CoverHint, HintFields, NativeHint};
use mercs2_core::glam::Vec3;

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The cases that returned, and how many did not.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// One call a stub recorded: the stub's name and per argument its word and the bytes behind it (empty for a plain word).
    pub struct Call {
        pub stub: String,
        pub args: Vec<(u32, Vec<u8>)>,
    }

    /// The `calls` output of one case, laid out as the header's `# stub:` lines say (`<index> <name> at=0x… args=<name>:<word or
    /// bytes>,…`): `u32` count, then per call the stub's index, the return address, and per argument its word and its bytes.
    pub fn calls(v: &Vectors, bytes: &[u8]) -> Vec<Call> {
        let mut stubs: Vec<(String, Vec<usize>)> = Vec::new();
        for (k, value) in &v.header {
            if k == "stub" {
                let mut parts = value.split_whitespace();
                let _index = parts.next();
                let name = parts.next().expect("stub name").to_string();
                let args = value.split("args=").nth(1).expect("stub args").split(',').map(|a| a.rsplit(':').next().unwrap_or("word")).map(|n| n.parse::<usize>().unwrap_or(0)).collect();
                stubs.push((name, args));
            }
        }
        let n = word(bytes, 0) as usize;
        let mut at = 4;
        let mut out = Vec::new();
        for _ in 0..n {
            let (name, widths) = &stubs[word(bytes, at) as usize];
            at += 8;
            let mut args = Vec::new();
            for &w in widths {
                let value = word(bytes, at);
                at += 4;
                args.push((value, bytes[at..at + w].to_vec()));
                at += w;
            }
            out.push(Call { stub: name.clone(), args });
        }
        assert_eq!(at, bytes.len(), "the calls output is read to its end");
        out
    }
}

use support::{calls, load, returned, word};

/// The addresses of the names of the fields the exe reads through the poked readers, which record nothing (the `edx` of each
/// call in `0x65C180`, `0x65C1EA`, `0x65C200`, `0x65C233`, `0x65C266`, `0x65C27C`, `0x65C295`).
fn name_address(field: &str) -> u32 {
    match field {
        "CoverFireTimer" => 0xBC95E8,
        "CoverPosition" => 0xBC95F8,
        "FirePosition" => 0xBC9608,
        "FacingYawOrRadius" => 0xBC9618,
        "CoverRange" => 0xBC962C,
        "RestrictRadius" => 0xBC9638,
        other => panic!("{other} is read through a stub that records its name"),
    }
}

/// What the port is asked, and what the exe's readers answered in the file under test.
struct Replay {
    /// `defaults`: every reader answers the default it is given (file `_a`); else the values of file `_b`.
    defaults: bool,
    asked: Vec<String>,
    enums: usize,
    ended: usize,
}

impl Replay {
    fn new(defaults: bool) -> Replay {
        Replay { defaults, asked: Vec::new(), enums: 0, ended: 0 }
    }
}

impl HintFields for Replay {
    fn int(&mut self, field: &'static str, default: u32) -> u32 {
        self.asked.push(format!("int {field} {default}"));
        if self.defaults {
            0
        } else {
            0x1111_1111
        }
    }
    fn enumeration(&mut self, field: &'static str, kind: &'static str, default: &'static str) -> u32 {
        self.asked.push(format!("enum {field} {kind} {default}"));
        self.enums += 1;
        // file `_a`'s stub answers 0 whatever the default; file `_b`'s answers 2, 3, 1, 4, 5 in the order of the calls
        if self.defaults {
            0
        } else {
            [2, 3, 1, 4, 5][self.enums - 1]
        }
    }
    fn float(&mut self, field: &'static str, default: f32) -> f32 {
        self.asked.push(format!("float {field}"));
        if self.defaults {
            default
        } else {
            name_address(field) as f32
        }
    }
    fn vec3(&mut self, field: &'static str) -> Vec3 {
        self.asked.push(format!("vec3 {field}"));
        if self.defaults {
            Vec3::ZERO
        } else {
            let a = name_address(field);
            Vec3::new(f32::from_bits(a), f32::from_bits(a + 1), f32::from_bits(a + 2))
        }
    }
    fn end_of_record(&mut self) {
        self.asked.push("end".to_string());
        self.ended += 1;
    }
}

/// The text of a name or a default the exe recorded: its bytes up to the first 0.
fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]).into_owned()
}

fn check(text_of_vectors: &str, defaults: bool) {
    let v = load(text_of_vectors, "0x0065c180");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (22, 0), "0065c180: cases");
    for c in ok {
        let made = calls(&v, &c.outputs[1]);
        let mut replay = Replay::new(defaults);
        let NativeHint { key, record } = CoverHint::read_native(&mut replay);
        // the calls the stubs recorded: the integer, the five enumerations, the move of the stream and the insert
        let names: Vec<&str> = made.iter().map(|m| m.stub.as_str()).collect();
        assert_eq!(names, ["int", "enum", "enum", "enum", "enum", "enum", "seek", "insert"], "case {}: the calls", c.index);
        // the port's asks, with the fields the poked readers did not record left out, in the same order as the exe's
        let recorded: Vec<String> = made
            .iter()
            .filter_map(|m| match m.stub.as_str() {
                "int" => Some(format!("int {} {}", text(&m.args[0].1), m.args[1].0)),
                "enum" => Some(format!("enum {} {} {}", text(&m.args[0].1), text(&m.args[1].1), text(&m.args[2].1))),
                "seek" => Some("end".to_string()),
                _ => None,
            })
            .collect();
        let asked: Vec<String> = replay.asked.iter().filter(|a| a.starts_with("int") || a.starts_with("enum") || *a == "end").cloned().collect();
        assert_eq!(asked, recorded, "case {}: the fields asked for, their types and defaults", c.index);
        // the float and vector fields, which the poked readers answered, are between those in this order
        let others: Vec<&String> = replay.asked.iter().filter(|a| a.starts_with("float") || a.starts_with("vec3")).collect();
        let expect = ["float CoverFireTimer", "vec3 CoverPosition", "vec3 FirePosition", "float FacingYawOrRadius", "float CoverRange", "float RestrictRadius"];
        assert_eq!(others, expect, "case {}: the float and vector fields", c.index);
        assert_eq!(replay.ended, 1, "case {}: the stream is moved on once", c.index);
        assert_eq!(replay.asked.last().map(String::as_str), Some("end"), "case {}: after the last field", c.index);
        // the move of the stream: to [0xEDC6C8] + [0xEDBABC], its high word and 1
        let seek = made.iter().find(|m| m.stub == "seek").expect("one move");
        let (base, size) = (word(&c.inputs[2], 0), word(&c.inputs[3], 0));
        assert_eq!((seek.args[1].0, seek.args[2].0, seek.args[3].0), (base + size, 0, 1), "case {}: the move", c.index);
        // the insert: the container 0xDF8008, the guid, 0, the key, and the record
        let insert = made.iter().find(|m| m.stub == "insert").expect("one insert");
        assert_eq!(insert.args[0].0, 0xDF_8008, "case {}: the container", c.index);
        assert_eq!(insert.args[1].0, word(&c.inputs[0], 0), "case {}: the guid", c.index);
        assert_eq!(insert.args[2].0, 0, "case {}: the third argument", c.index);
        assert_eq!(insert.args[3].0, key, "case {}: the key", c.index);
        assert_eq!(insert.args[4].1[..], record[..], "case {}: the record", c.index);
    }
}

/// `0x65C180` with the readers answering their defaults: the order of the fields, their names and defaults, the layout of the
/// record and the defaults of the floats and vectors. The enumerations' answers (stubbed 0 for "Offset", "None", "False") are
/// not the enumeration registry's, which the port's reader of a real record resolves.
#[test]
fn fn_0065c180_cover_hint_native_reader_defaults() {
    check(include_str!("fn_vectors/0065c180_a.vec"), true);
}

/// `0x65C180` with readers that answer values telling the fields apart: where each field lands in the record.
#[test]
fn fn_0065c180_cover_hint_native_reader_distinct_values() {
    check(include_str!("fn_vectors/0065c180_b.vec"), false);
}
